import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

// The store over fake transports: the link it reports, and what happens to requests when a connection is lost.

private let endpoint = Endpoint.remote(url: URL(string: "ws://127.0.0.1:1")!)

/// A session list with these sessions, live: what a test that watches some needs, and waits for
/// (`store.sessions.count`). The link reads connected just before the list is applied, and applying one without a
/// watched session forgets it, as one that ended.
private func liveSessions(_ keys: Int64...) -> JSON {
    .object([
        "type": .string("sessions"), "drafts": .array([]), "draft_revision": .integer(0), "groups": .array([]),
        "sessions": .array(
            keys.map { key in
                .object([
                    "key": .integer(key), "kind": .string("session"), "project": ProjectRef.at("/p/app").json,
                    "runtime": .string("sandbox"), "reviewers": .array([.object(["kind": .string("follow")])]),
                    "gates": Gates.defaults.json, "created_at": .integer(key), "updated_at": .integer(key),
                    "checkout": .object(["kind": .string("worker"), "name": .string("w\(key)")]),
                    "state": .string("live"), "status": .string("idle"), "active_at": .integer(0),
                    "clients": .integer(0),
                ])
            }),
    ])
}

/// A daemon that pushes the session list after `sessions.subscribe`, and answers the rest with `rest`.
private func daemon(
    sessions: JSON = emptySessions,
    _ rest: @escaping @Sendable (String, JSON) -> FakeTransport.Answer = FakeTransport.standard
) -> FakeConnector {
    FakeConnector {
        let transport = FakeTransport()
        await transport.setAnswer { type, json in
            if type == "sessions.subscribe" {
                Task { await transport.push(sessions) }
                return .ok(.object([:]))
            }
            return rest(type, json)
        }
        return transport
    }
}

@MainActor
private func store(_ fake: FakeConnector, liveness: Liveness = fastLiveness, unsent: UnsentStorage = .memory) -> Store {
    Store(
        endpoint: endpoint, client: "test", device: .iphone, connector: fake.connector(liveness), unsent: unsent)
}

@Test @MainActor func connectedOnlyOnceTheSessionListArrived() async throws {
    let fake = FakeConnector {
        let transport = FakeTransport()
        // Subscribing answers, but the list hasn't come yet.
        await transport.setAnswer { _, _ in .none }
        return transport
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { fake.last != nil }
    try await Task.sleep(for: .milliseconds(80))
    #expect(store.link == .connecting(attempt: 1))
}

@Test @MainActor func aQuietConnectionIsUnresponsiveThenReplaced() async throws {
    let fake = daemon()
    let store = store(fake, liveness: patientLiveness)
    store.start()
    defer { store.stop() }
    try await until("\(store.link)") { store.link == .connected }
    await fake.last?.setSilent(true)
    try await until("\(store.link)") { store.link == .unresponsive }
    // The probe fails: a new connection takes over.
    try await until("\(store.link) \(fake.transports.count)") { store.link == .connected && fake.transports.count == 2 }
}

@Test @MainActor func aSlowPongIsUnresponsiveThenConnectedAgain() async throws {
    let fake = daemon()
    let store = store(fake, liveness: patientLiveness)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    // Slower than `unresponsiveAfter`, quicker than `answer`.
    await fake.last?.setPongDelay(.seconds(1))
    try await until("\(store.link)") { store.link == .unresponsive }
    try await until("\(store.link)") { store.link == .connected }
    #expect(fake.transports.count == 1, "it answered: the same connection")
}

@Test @MainActor func aReadLostWithItsConnectionIsRetriedOnTheNext() async throws {
    let fake = daemon { type, _ in
        type == "projects.list" ? .ok(.object(["favorites": .array([]), "recent": .array([])])) : .ok(.object([:]))
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    let first = try #require(fake.last)
    await first.setAnswer { _, _ in .none }
    let read = Task { try await store.projectsList() }
    try await until { await first.count("projects.list") == 1 }
    await first.reset()
    _ = try await read.value
    #expect(fake.transports.count == 2)
    #expect(await fake.transports[1].count("projects.list") == 1, "sent once more on the new connection")
}

/// A worker's deletion whose answer is lost is asked for again: the host joins it to the one it accepted (#526).
@Test @MainActor func aWorkerDeletionLostWithItsConnectionIsSentAgain() async throws {
    let fake = daemon { type, _ in
        .ok(.object(type == "worker.delete" ? ["state": .string("deleting")] : [:]))
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    let none = JSON.object(["state": .string("listed"), "first": .array([]), "total": .integer(0)])
    let check = try JSON.object([
        "worker": .object(["name": .string("fix"), "path": .string("/p/app.workers/fix")]),
        "sessions": .array([]), "leftovers": .object(["changes": none, "commits": none]), "children": .array([]),
        "seen": .object([:]),
    ]).decode(WorkerDeleteCheck.self)
    let first = try #require(fake.last)
    await first.setAnswer { _, _ in .none }
    let deletion = Task { try await store.deleteWorker(check, deleteSessions: false) }
    try await until { await first.count("worker.delete") == 1 }
    await first.reset()
    #expect(try await deletion.value == .accepted)
    #expect(await fake.transports[1].count("worker.delete") == 1)
}

@Test @MainActor func aChangeLostWithItsConnectionFailsUnconfirmed() async throws {
    let fake = daemon { type, _ in type == "session.rename" ? .none : .ok(.object([:])) }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    let rename = Task { try await store.rename(1, title: "x") }
    try await until { await fake.last?.count("session.rename") == 1 }
    await fake.last?.reset()
    await #expect(throws: Connection.RequestError.unconfirmed) { try await rename.value }
}

@Test @MainActor func aChangeWithNoConnectionIsNotSent() async throws {
    let store = store(daemon())
    await #expect(throws: Connection.RequestError.notSent) { try await store.rename(1, title: "x") }
}

/// The bug behind #751: one refused request's reason showed on every screen afterwards. A failure goes only to the
/// request that failed; the next request succeeds with nothing left over.
@Test @MainActor func aRefusalGoesOnlyToItsRequest() async throws {
    let fake = daemon { type, _ in type == "session.rename" ? .refused("invalid config") : .ok(.object([:])) }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    await #expect(throws: Connection.RequestError.refused("invalid config")) {
        try await store.rename(1, title: "x")
    }
    try await store.stopSession(1)
    #expect(store.watchFailures.isEmpty)
}

/// A refused watch is kept for its session only, for its conversation to show, until it's watched again.
@Test @MainActor func aRefusedWatchIsKeptForItsSessionUntilWatchedAgain() async throws {
    let fake = daemon(sessions: liveSessions(7, 8)) { type, json in
        type == "session.watch" && json["session"] == .integer(7) ? .refused("invalid config") : .ok(.object([:]))
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected && store.sessions.count == 2 }
    store.watch(7)
    store.watch(8)
    try await until("\(store.watchFailures)") { store.watchFailures[7] != nil }
    #expect(store.watchFailures == [7: "invalid config"])
    store.unwatch(7)
    #expect(store.watchFailures.isEmpty, "no screen shows it")
}

/// A stopped session is read from its file: the lists, which don't have it live (or at all), leave it, its older pages
/// load up to an item asked for, and it's let go once it goes live, for its screen to watch its view.
@Test @MainActor func aStoppedSessionsConversationStaysThroughListsUntilItsLive() async throws {
    let items = { @Sendable (ids: ClosedRange<Int64>) -> JSON in
        .array(
            ids.map { id in
                .object([
                    "type": .string("user"), "id": .integer(id), "timestamp": .integer(id),
                    "content": .string("message \(id)"),
                ])
            })
    }
    let fake = daemon(sessions: liveSessions(8)) { type, json in
        guard type == "conversation.history", case .integer(let before)? = json["before"] else {
            return .ok(.object([:]))
        }
        // Two at a time, down to the first.
        let first = max(before - 2, 1)
        return .ok(.object(["items": items(first...(before - 1)), "has_more": .bool(first > 1)]))
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected && store.sessions.count == 1 }
    let transport = try #require(fake.last)
    store.watch(7, as: .stopped)
    try await until { await transport.count("session.watch") == 1 }
    await transport.push(
        .object([
            "type": .string("snapshot"), "session": .integer(7), "view": .integer(70), "seq": .integer(0),
            "items": items(9...10), "has_more": .bool(true), "first_id": .integer(1), "state": .null,
        ]))
    try await until { store.models[7]?.items.count == 2 }
    #expect(store.models[7]?.state == nil)
    #expect(try await store.load(7, through: 5))
    #expect(store.models[7]?.items.map(\.id) == Array(5...10), "no further than it was asked")
    #expect(try await !store.load(7, through: 0), "the conversation doesn't go back to it")
    await transport.push(liveSessions(8, 9))
    try await until { store.sessions.count == 2 }
    #expect(store.models[7] != nil)
    await transport.push(liveSessions(7, 8))
    try await until { store.entry(7) != nil }
    #expect(store.models[7] == nil)
}

/// Work lost with the connection goes again after reconnecting, in the order it was made: a text save typed before a
/// message to another session goes first; one for the message's own session is dropped by it (sending ends the draft).
@Test @MainActor func lostWorkGoesAgainInTheOrderItWasMade() async throws {
    let fake = daemon()
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    let first = try #require(fake.last)
    await first.setSilent(true)
    // Not answered: the connection is dead.
    let other = Task { try await store.saveDraft(key: "k", target: .session(9), text: "typed", at: 5) }
    try await until { store.unsavedDrafts.count == 1 }
    let own = Task { try await store.saveDraft(key: "box", target: .session(1), text: "hel", at: 6) }
    try await until { store.unsavedDrafts.count == 2 }
    store.send(1, text: "hello", at: 7)
    await #expect(throws: Connection.RequestError.self) { try await other.value }
    await #expect(throws: Connection.RequestError.self) { try await own.value }
    try await until("\(fake.transports.count)") { fake.transports.count == 2 }
    let second = fake.transports[1]
    try await until { store.unsavedDrafts.isEmpty && store.outbox.isEmpty }
    let order = await second.types().filter { $0 == "session.send" || $0 == "draft.save" }
    #expect(order == ["draft.save", "session.send"])
    let saved = await second.received.filter { $0.type == "draft.save" }.map { $0.json["draft"]?.string }
    #expect(saved == ["k"], "the box's own save was ended by the send")
}

/// A message sent and a text saved while a probe is slow (unresponsive) go once the pong comes, on the same connection.
@Test @MainActor func workKeptWhileUnresponsiveGoesWhenItAnswersAgain() async throws {
    let fake = daemon()
    let store = store(fake, liveness: patientLiveness)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    let transport = try #require(fake.last)
    await transport.setPongDelay(.seconds(2))
    try await until("\(store.link)") { store.link == .unresponsive }
    store.send(1, text: "while it was quiet")
    await #expect(throws: Connection.RequestError.notSent) {
        try await store.saveDraft(key: "k", target: .session(2), text: "typed", at: 5)
    }
    await transport.setPongDelay(.zero)
    try await until("\(store.link) \(store.outbox) \(store.unsavedDrafts)") {
        store.link == .connected && store.outbox.isEmpty && store.unsavedDrafts.isEmpty
    }
    #expect(fake.transports.count == 1, "the same connection")
    #expect(await transport.count("session.send") == 1)
    #expect(await transport.count("draft.save") == 1)
}

/// A watch lost with its connection (the phone, 2026-12-11 09:37:49: the drop came 20 ms after the watch was written)
/// leaves no error: the reconnect watches again.
@Test @MainActor func aLostWatchLeavesNoError() async throws {
    let fake = daemon(sessions: liveSessions(7))
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected && store.sessions.count == 1 }
    // The first connection takes the watch and dies before answering it.
    let first = try #require(fake.last)
    await first.setAnswer { _, _ in .none }
    store.watch(7)
    try await until { await first.count("session.watch") == 1 }
    await first.reset()
    try await until { fake.transports.count == 2 && store.link == .connected }
    try await until { await fake.transports[1].count("session.watch") == 1 }
    #expect(store.watchFailures.isEmpty)
}

/// The phone, 2026-12-10 23:13: a save and a message went out on a connection that had died unnoticed; once the drop
/// was seen, the store reconnected and delivered the message, and the box kept "disconnected" through every later save.
/// Now: the message is delivered once, the save again, and the box shows nothing.
@Test @MainActor func aDropLeavesNoErrorInTheBox() async throws {
    let fake = daemon()
    let store = store(fake)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    let box = PromptDraft(store: store, target: .session(1), key: "k")
    await fake.last?.setSilent(true)
    box.edit("and the")
    let saving = Task { await box.commit() }
    store.send(1, text: "and the")
    box.sent()
    #expect(await saving.value == .lost)
    box.edit("")
    await box.commit()
    try await until { store.link == .connected && fake.transports.count == 2 }
    try await until { store.outbox.isEmpty && store.unsavedDrafts.isEmpty }
    let second = fake.transports[1]
    #expect(await second.count("session.send") == 1)
    #expect(box.refusal == nil)
    box.edit("next")
    #expect(await box.commit() == .saved)
    #expect(box.refusal == nil)
}

/// Back in the foreground with a connection that died meanwhile: a replacement opens beside it and takes over, before
/// the old one's probe would have failed.
@Test @MainActor func theForegroundReplacesAQuietConnection() async throws {
    let fake = daemon()
    // A slow answer window, so the replacement wins well before the probe fails.
    let liveness = Liveness(
        idle: .seconds(30), overdue: .seconds(30), answer: .seconds(60), replaceAfter: .milliseconds(40))
    let store = store(fake, liveness: liveness)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    await fake.last?.setSilent(true)
    let started = ContinuousClock.now
    store.wake(.foreground)
    // The second transport is there as soon as it opens, before it takes over: the first one closes when it does.
    try await until("\(store.link) \(fake.transports.count)") {
        guard fake.transports.count == 2, store.link == .connected else { return false }
        return await fake.transports[0].closed
    }
    #expect(started.duration(to: .now) < .seconds(30), "replaced without waiting for the probe")
}

/// The first ping after the phone wakes its radio is often slow: an answer later than `replaceAfter` but within
/// `unresponsiveAfter` drops the replacement and never shows the link unresponsive (the phone, 2026-12-11 09:00:34: a
/// 308 ms pong).
@Test @MainActor func aSlowFirstPingIsNotShownAsUnresponsive() async throws {
    // Opening a connection through the proxy takes longer than the late answer (about 140 ms on the phone).
    let opened = OpenCount()
    let plain = daemon()
    let fake = FakeConnector {
        if await opened.next() > 1 { try await Task.sleep(for: .seconds(1)) }
        return try await plain.connector(fastLiveness).open("") as! FakeTransport
    }
    let liveness = Liveness(
        idle: .seconds(30), overdue: .seconds(30), answer: .seconds(5), replaceAfter: .milliseconds(30),
        unresponsiveAfter: .seconds(2))
    let store = store(fake, liveness: liveness)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    await fake.last?.setPongDelay(.milliseconds(80))
    var links: [Store.Link] = []
    let watcher = Task { @MainActor in
        while !Task.isCancelled {
            if links.last != store.link { links.append(store.link) }
            try? await Task.sleep(for: .milliseconds(5))
        }
    }
    store.wake(.foreground)
    try await Task.sleep(for: .milliseconds(1300))
    watcher.cancel()
    #expect(!links.contains(.unresponsive), "\(links)")
    #expect(store.link == .connected)
    #expect(await fake.transports[0].closed == false, "the answer kept the connection")
}

@Test @MainActor func theForegroundKeepsAConnectionThatAnswers() async throws {
    let fake = daemon()
    // Time enough to answer before a replacement would open, and no other probe out meanwhile.
    var liveness = fastLiveness
    liveness.idle = .seconds(30)
    liveness.replaceAfter = .seconds(1)
    let store = store(fake, liveness: liveness)
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    store.wake(.foreground)
    try await Task.sleep(for: .milliseconds(1300))
    #expect(fake.transports.count == 1)
    #expect(store.link == .connected)
}
