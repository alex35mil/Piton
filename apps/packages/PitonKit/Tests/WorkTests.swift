import Foundation
import Testing

@testable import PitonKit

// Boards, items' pages, and the user's changes: the daemon's lines as it writes them, and the store over a made-up host that
// applies each change once by its key, as the real one does.

private func lines(_ name: String) throws -> [Data] {
    let url = try #require(Bundle.module.url(forResource: name, withExtension: nil, subdirectory: "Fixtures"))
    return try String(contentsOf: url, encoding: .utf8).split(separator: "\n").map { Data($0.utf8) }
}

private func update(_ line: Data) throws -> WorkUpdate {
    guard case .work(let update) = try JSONDecoder().decode(Incoming.self, from: line) else {
        throw CancellationError()
    }
    return update
}

@Test func aBoardIsPutTogetherFromItsLines() throws {
    let lines = try lines("work.jsonl")
    var work = HostWork()
    let (first, second) = (work.watch(.board(7)), work.watch(.board(7)))
    #expect(first && !second, "another screen shares it")
    #expect(try work.receive(update(lines[0])) == nil)
    let board = try #require(work.boards[7])
    #expect(board.cards.map(\.id) == [3, 12, 14], "in the user's order")
    let card = board.cards[1]
    #expect(card.name == "#40" && card.kind == .task(.bugfix) && card.stage == .implementing && card.asks)
    #expect(card.waitsFor == ["P-9"] && card.moves == [.done, .canceled] && card.priority?.name == "Urgent")
    #expect(board.cards(in: .backlog).map(\.kind) == [.epic, .review])
    #expect(board.head.locked == nil && board.head.choices.taskLabels.first?.names == ["Small", "Large"])

    #expect(try work.receive(update(lines[1])) == nil)
    let changed = try #require(work.boards[7])
    #expect(changed.cards.map(\.id) == [12, 3], "one moved and one is gone")
    #expect(changed.cards[0] == card && changed.head.locked == "it isn't there")
    let (one, last) = (work.unwatch(.board(7)), work.unwatch(.board(7)))
    #expect(!one && last)
    #expect(work.boards.isEmpty)
}

@Test func aPageHasEveryPart() throws {
    let lines = try lines("work.jsonl")
    var work = HostWork()
    _ = work.watch(.page(12))
    #expect(try work.receive(update(lines[2])) == nil)
    let page = try #require(work.pages[12])
    #expect(page.item.number == "P-12" && page.item.can.waive && page.item.missingLabels == ["size"])
    #expect(page.item.priority?.name == nil && page.item.writtenWith?.model == "a/one")
    #expect(page.comments.map(\.editable) == [true, true, false])
    #expect(page.comments[2].author == .person(name: "ann"))
    let states = page.attempts.first?.deliveries.map(\.state)
    #expect(states == [.merged(commit: "abc", at: 8), .dropped, .submitted, .open])
    #expect(page.documents.first?.conflicts?.first?.found == .edit)
    #expect(page.files.map(\.path) == ["designs/a.html"])
    #expect(Set(page.blockers.map(\.by)) == [.item(9), .issue("github:acme/app#50")])
    #expect(page.subtasks.map(\.name) == ["P-13"])
    #expect(page.history.map(\.became) == [.state(.todo), .stage(attempt: 2, .planning)])
    #expect(try work.receive(update(lines[3])) == nil)
    #expect(work.pages[12]?.comments.map(\.id) == [2, 3])

    let found = try JSONDecoder().decode(FoundWorkList.self, from: lines[4]).items
    #expect(found.map(\.project.id) == [7])
    let revisions = try JSONDecoder().decode(DocumentRevisionList.self, from: lines[5]).revisions
    let agent = DocumentRevision.Writer.agent(WrittenWith(harness: "Pi", model: "a/one"))
    #expect(revisions.map(\.by) == [.user, agent, .folder, .piton])
}

/// What the user saw goes back to the host as it came.
@Test func scratchFilesGoBackAsTheHostNamedThem() throws {
    let lines = try lines("work.jsonl")
    let scratch = try #require(JSONDecoder().decode(RemovableScratchReply.self, from: lines[6]).scratch)
    #expect(scratch.files == 3 && scratch.bytes == 5_000_000_000)
    #expect(try JSONDecoder().decode(RemovableScratchReply.self, from: lines[7]).scratch == nil)
    let said = try #require(JSONDecoder().decode(JSON.self, from: lines[6])["scratch"])
    let request = Request.attemptRemoveScratch(2, seen: scratch).json(id: "1")
    #expect(request["type"] == .string("attempt.remove_scratch") && request["attempt"] == .integer(2))
    #expect(request["seen"] == said)
}

/// A change that doesn't follow the last one: everything is asked for, and what's here stays until it comes.
@Test func aMissedChangeIsNoticed() throws {
    let lines = try lines("work.jsonl")
    var work = HostWork()
    _ = work.watch(.board(7))
    #expect(try work.receive(update(lines[1])) == nil, "nothing to change before all of it came")
    #expect(work.boards[7] == nil)
    _ = try work.receive(update(lines[0]))
    _ = try work.receive(update(lines[1]))
    #expect(try work.receive(update(lines[1])) == .board(7))
    #expect(work.awaited && work.boards[7]?.cards.count == 2)
    _ = try work.receive(update(lines[0]))
    #expect(!work.awaited && work.boards[7]?.cards.count == 3)
}

/// One line for each kind of change, which the daemon's tests read.
@Test func everyChangeIsWrittenAsTheDaemonReadsIt() throws {
    let words = WorkChange.Words(from: "Fix", to: "Fix login")
    let changes: [WorkChange] = [
        .add(
            .init(
                project: 7, kind: .task(.bugfix), title: "Fix login", text: "It fails.", state: .todo, priority: 1,
                parent: 3, labels: ["Small"])),
        .add(.init(project: 7, kind: .epic, title: "Local first", state: .backlog)),
        .title(12, words), .text(12, .init(from: "a", to: "b", anew: true)), .kind(12, .chore),
        .state(12, .inProgress), .priority(12, nil), .parent(12, 3), .addLabel(12, "Small"),
        .removeLabel(12, "Small"), .place(12, .above, 13), .comment(12, "Hi"),
        .editComment(5, .init(from: "Hi", to: "Ho")), .block(12, by: 13),
        .unblock(12, by: .issue("github:acme/app#40")), .waive(12),
        .editDocument(attempt: 2, path: "plan.md", base: nil, text: "# Plan"),
        .settleDocument(attempt: 2, seen: .init(id: 4, shown: 3, theirs: 5), text: "mine"),
    ]
    let written = try lines("work-changes.jsonl").map { try JSONDecoder().decode(JSON.self, from: $0) }
    #expect(changes.map(\.json) == written)
    let kept = try JSONDecoder().decode([WorkChange].self, from: JSONEncoder().encode(changes))
    #expect(kept == changes, "as the device keeps them")
}

// MARK: The queue, over a made-up host

private let endpoint = Endpoint.remote(url: URL(string: "ws://127.0.0.1:1")!)

/// The comments of item 12 on the host, which outlive its connections.
private final class Host: @unchecked Sendable {
    // @unchecked: under `lock`.
    private let lock = NSLock()
    private var applied: [String: String] = [:]
    private var order: [String] = []
    private var revision: Int64 = 1

    var comments: [String] { lock.withLock { order.compactMap { applied[$0] } } }

    private func comment(_ index: Int) -> JSON {
        .object([
            "key": .string("comment/\(index)"), "part": .string("comment"), "id": .integer(Int64(index)),
            "author": .object(["type": .string("user")]), "text": .string(applied[order[index]] ?? ""),
            "created_at": .integer(Int64(index)), "editable": .bool(true),
        ])
    }

    /// The page as a whole.
    func page(_ item: JSON) -> JSON {
        lock.withLock {
            .object([
                "type": .string("item"), "item": .integer(12), "revision": .integer(revision),
                "parts": .array([item] + order.indices.map(comment)),
            ])
        }
    }

    /// Applies a comment once, and the line that shows it; none when it was applied before.
    func apply(_ request: JSON) -> JSON? {
        lock.withLock {
            guard let key = request["key"]?.string, let text = request["change"]?["text"]?.string,
                applied[key] == nil
            else { return nil }
            applied[key] = text
            order.append(key)
            revision += 1
            return .object([
                "type": .string("item_change"), "item": .integer(12), "revision": .integer(revision),
                "set": .array([comment(order.count - 1)]), "gone": .array([]),
            ])
        }
    }
}

private func pageItem() throws -> JSON {
    let page = try JSONDecoder().decode(JSON.self, from: lines("work.jsonl")[2])
    return try #require(page["parts"]?.array?.first { $0["part"]?.string == "item" })
}

/// A connection to `host` under the ID `named`. The change with the text `losing` is applied and never answered.
private func connection(to host: Host, named: String = "mine", losing: String? = nil) throws -> FakeConnector {
    let (item, state) = (try pageItem(), try stateLine(named))
    return FakeConnector {
        let transport = FakeTransport()
        await transport.setAnswer { type, json in
            switch type {
            case "sessions.subscribe": return .after([emptySessions, state], .object([:]))
            case "item.watch": return .after([host.page(item)], .object([:]))
            case "work.change":
                let text = json["change"]?["text"]?.string
                if text == "refused" {
                    let refused: JSON = .object([
                        "code": .string("changed"), "now": .string("theirs"), "yours": .string("refused"),
                    ])
                    return .ok(.object(["refused": refused, "message": .string("it changed")]))
                }
                let line = host.apply(json)
                if text == losing { return .none }
                return .after(line.map { [$0] } ?? [], .object(["item": .integer(12)]))
            default: return .ok(.object([:]))
            }
        }
        return transport
    }
}

private func scratch() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "piton-work-\(UUID().uuidString)")
}

@MainActor private func store(_ fake: FakeConnector, _ root: URL) -> Store {
    Store(
        endpoint: endpoint, client: "test", device: .iphone, connector: fake.connector(fastLiveness),
        unsent: .directory(root))
}

private func onDisk(_ root: URL) async -> [UnsentChange] {
    switch await UnsentWriter(.directory(root), endpoint: endpoint).load() {
    case .work(let work): work.changes
    case .none, .setAside, .failed: []
    }
}

/// A change made without a connection outlives the app. One whose answer got lost goes again under the same key. Each is
/// applied once.
@Test @MainActor func aChangeMadeOfflineIsAppliedOnceAfterARelaunch() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let host = Host()
    var first: Store? = store(try connection(to: host), root)
    #expect(first?.change(.comment(12, "never connected")) == nil, "nothing was shown yet")
    first?.start()
    try await until { first?.daemon?.hostID == "mine" }
    first?.stop()
    let id = first?.change(.comment(12, "offline"))
    try await until { await onDisk(root).map(\.id) == [id] }
    first = nil
    #expect(host.comments.isEmpty)

    // It arrives, and the app ends before the answer.
    let losing = try connection(to: host, losing: "offline")
    var second: Store? = store(losing, root)
    second?.start()
    try await until { host.comments == ["offline"] }
    second?.stop()
    #expect(await onDisk(root).map(\.id) == [id], "it isn't known to be applied")
    second = nil

    let fake = try connection(to: host)
    let third = store(fake, root)
    third.watch(.page(12))
    third.start()
    defer { third.stop() }
    try await until { await fake.last?.count("work.change") == 1 && third.unsentChanges.isEmpty }
    let key = await fake.last?.received.first { $0.type == "work.change" }?.json["key"]?.string
    #expect(key == id)
    #expect(host.comments == ["offline"])
    #expect(third.page(12)?.comments.map(\.text) == ["offline"])
    try await until { await onDisk(root).isEmpty }
}

@Test @MainActor func aChangeWaitsForItsOwnHost() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let (mine, other) = (Host(), Host())
    var made: Store? = store(try connection(to: mine), root)
    made?.start()
    try await until { made?.daemon?.hostID == "mine" }
    made?.stop()
    made?.change(.comment(12, "for mine"))
    try await until { await onDisk(root).count == 1 }
    made = nil

    let elsewhere = store(try connection(to: other, named: "another"), root)
    elsewhere.start()
    try await until { elsewhere.daemon?.hostID == "another" && elsewhere.unsentChanges.count == 1 }
    // One that does go shows that the queue was gone through.
    elsewhere.change(.comment(12, "for another"))
    try await until { other.comments == ["for another"] }
    try await until { elsewhere.unsentChanges.map(\.host) == ["mine"] }
    await elsewhere.flushUnsent()
    elsewhere.stop()

    let home = store(try connection(to: mine), root)
    home.start()
    defer { home.stop() }
    try await until { mine.comments == ["for mine"] && home.unsentChanges.isEmpty }
}

/// A refused change stays with both versions, and what comes after it goes on. The user sends another one of it, or drops it.
@Test @MainActor func aRefusedChangeWaitsForTheUser() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let host = Host()
    let store = store(try connection(to: host), root)
    store.start()
    defer { store.stop() }
    try await until { store.daemon?.hostID == "mine" }
    let refused = try #require(store.change(.comment(12, "refused")))
    store.send(1, text: "a message")
    store.change(.comment(12, "after"))
    try await until { host.comments == ["after"] && store.unsentWork.entries.count == 1 }
    let refusal = WorkRefusal(message: "it changed", versions: .init(now: "theirs", yours: "refused"))
    #expect(store.unsentChanges.map(\.state) == [.refused(refusal)])
    try await until { await onDisk(root).map(\.state) == [.refused(refusal)] }

    store.retryChange(refused, as: .comment(12, "both"))
    try await until { store.unsentChanges.isEmpty }
    #expect(host.comments == ["after", "both"])
    let again = try #require(store.change(.comment(12, "refused")))
    try await until { store.unsentChanges.first?.state == .refused(refusal) }
    store.dropChange(again)
    #expect(store.unsentChanges.isEmpty)
    try await until { await onDisk(root).isEmpty }
}

/// Once a change is done, what's shown has it, also when the page is being sent anew just then.
@Test @MainActor func aChangeIsDoneOnceItShows() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let host = Host()
    let fake = try connection(to: host)
    let store = store(fake, root)
    store.watch(.page(12))
    store.start()
    defer { store.stop() }
    try await until { store.page(12) != nil }
    for number in 1...20 {
        store.change(.comment(12, "\(number)"))
        while !store.unsentChanges.isEmpty { await Task.yield() }
        #expect(store.page(12)?.comments.count == number)
    }
    // A line that doesn't follow the last: all of it is asked for, and comes late.
    let transport = try #require(fake.last)
    let item = try pageItem()
    await transport.setAnswer { type, json in
        guard type == "work.change" else { return .ok(.object([:])) }
        _ = host.apply(json)
        return .ok(.object(["item": .integer(12)]))
    }
    let gap: JSON = .object([
        "type": .string("item_change"), "item": .integer(12), "revision": .integer(99), "set": .array([]),
        "gone": .array([]),
    ])
    let asked = await transport.count("item.watch")
    await transport.push(gap)
    try await until { await transport.count("item.watch") == asked + 1 }
    store.change(.comment(12, "late"))
    try await until { host.comments.last == "late" }
    try await Task.sleep(for: .milliseconds(50))
    #expect(store.unsentChanges.count == 1 && store.page(12)?.comments.count == 20)
    await transport.push(host.page(item))
    try await until { store.unsentChanges.isEmpty }
    #expect(store.page(12)?.comments.last?.text == "late")
}

/// The host took a change, and the connection drops while the page is still on its way: the change stays until it shows.
@Test @MainActor func aChangeThatNeverShowedGoesAgain() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let (host, item, state, sends) = (Host(), try pageItem(), try stateLine("mine"), Flag())
    let fake = FakeConnector {
        FakeTransport { type, json in
            switch type {
            case "sessions.subscribe": return .after([emptySessions, state], .object([:]))
            // The page doesn't come on the first connection.
            case "item.watch": return .after(sends.isOn ? [host.page(item)] : [], .object([:]))
            case "work.change":
                _ = host.apply(json)
                return .ok(.object(["item": .integer(12)]))
            default: return .ok(.object([:]))
            }
        }
    }
    let store = store(fake, root)
    store.watch(.page(12))
    store.start()
    defer { store.stop() }
    try await until { store.daemon != nil }
    let id = try #require(store.change(.comment(12, "late")))
    try await until { host.comments == ["late"] }
    try await Task.sleep(for: .milliseconds(50))
    #expect(store.unsentChanges.map(\.id) == [id], "nothing shows it yet")
    sends.turnOn()
    await fake.last?.reset()
    try await until { store.unsentChanges.isEmpty }
    #expect(host.comments == ["late"])
    #expect(store.page(12)?.comments.map(\.text) == ["late"])
}

/// A board the host won't send says why, and holds nothing up. The next connection asks for it again.
@Test @MainActor func aBoardThatDoesntComeSaysWhy() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let (state, board) = (try stateLine("mine"), try JSONDecoder().decode(JSON.self, from: lines("work.jsonl")[0]))
    let sends = Flag()
    let fake = FakeConnector {
        FakeTransport { type, _ in
            switch type {
            case "sessions.subscribe": .after([emptySessions, state], .object([:]))
            case "board.watch" where sends.isOn: .after([board], .object([:]))
            case "board.watch": .refused("there's no such project")
            default: .ok(.object([:]))
            }
        }
    }
    let store = store(fake, root)
    store.watch(.board(7))
    store.start()
    defer { store.stop() }
    try await until { store.workFailures[.board(7)] == "there's no such project" && store.daemon != nil }
    #expect(store.change(.waive(12)) != nil)
    try await until { store.unsentChanges.isEmpty }
    sends.turnOn()
    await fake.last?.reset()
    try await until { store.board(7)?.cards.count == 3 }
    #expect(store.workFailures.isEmpty)
}

private final class Flag: @unchecked Sendable {
    // @unchecked: under `lock`.
    private let lock = NSLock()
    private var on = false

    var isOn: Bool { lock.withLock { on } }
    func turnOn() { lock.withLock { on = true } }
}
