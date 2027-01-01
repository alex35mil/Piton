import Foundation
import Synchronization
import Testing

@testable import PitonKit

// What a push carries, what the app does with the user's response, and what the store tells the host. The payloads are
// the relay's (`payload` in relay/src/apns.ts, tested in relay/tests/relay.test.ts).

private func shown(_ action: [String: Any], chat: Int? = nil) throws -> ShownNotification {
    let payload: [String: Any] = [
        "kind": "show", "host": "h1", "session": 7, "chat": chat.map { $0 as Any } ?? NSNull(), "at": 5,
        "action": action,
    ]
    guard case .show(let shown)? = PushPayload(userInfo: ["aps": [:], "piton": payload]) else {
        throw Connection.RequestError.badReply("not shown")
    }
    return shown
}

@Test func payloadsDecode() throws {
    let approval = try shown(["kind": "approve", "question": "q1"], chat: 3)
    #expect(approval.action == .approve(question: "q1"))
    #expect(approval.chat == 3)
    let handled: [String: Any] = ["kind": "handled", "host": "h1", "session": 7, "at": 9, "badge": 2]
    #expect(PushPayload(userInfo: ["piton": handled]) == .handled(host: "h1", session: 7, at: 9, badge: 2))
    #expect(PushPayload(userInfo: ["aps": ["alert": "x"]]) == nil, "not Piton's")
}

@Test func responsesDoWhatTheNotificationOffers() throws {
    let finished = try shown(["kind": "reply"])
    #expect(NotificationReply(finished, .tapped, host: "h1") == .open(.session(7)))
    #expect(NotificationReply(finished, .text(" ship it \n"), host: "h1") == .send(.session(7), text: "ship it"))
    #expect(NotificationReply(finished, .text("  "), host: "h1") == .nothing)
    #expect(NotificationReply(finished, .yes, host: "h1") == .nothing, "not one of its actions")

    let chat = try shown(["kind": "reply"], chat: 3)
    #expect(NotificationReply(chat, .text("go"), host: "h1") == .send(.chat(3, session: 7), text: "go"))

    let approval = try shown(["kind": "approve", "question": "q1"])
    #expect(NotificationReply(approval, .yes, host: "h1") == .approve(.session(7), question: "q1"))
    #expect(NotificationReply(approval, .goToChat, host: "h1") == .open(.session(7)))
    let question = try shown(["kind": "open"], chat: 3)
    #expect(NotificationReply(question, .goToChat, host: "h1") == .open(.chat(3, session: 7)))
    #expect(NotificationReply(question, .yes, host: "h1") == .nothing, "not one of its actions")

    #expect(NotificationReply(finished, .text("go"), host: "h2") == .otherHost)
    #expect(NotificationReply(finished, .tapped, host: nil) == .otherHost)
}

@Test func theBuildSaysWhichPushServiceItsTokenIsFor() {
    func profile(_ value: String) -> Data {
        Data([0x30, 0x82, 0xff]) + Data("<key>aps-environment</key>\n\t\t<string>\(value)</string>".utf8)
    }
    #expect(PushEnvironment(provisioningProfile: nil) == .production, "TestFlight has none")
    #expect(PushEnvironment(provisioningProfile: profile("development")) == .development)
    #expect(PushEnvironment(provisioningProfile: profile("production")) == .production)
    let mac = "<key>com.apple.developer.aps-environment</key><string>development</string>"
    #expect(PushEnvironment(provisioningProfile: Data(mac.utf8)) == .development)
    let address = PushAddress(token: Data([0x0a, 0xff]), topic: "com.x", environment: .development)
    #expect(address.token == "0aff")
}

@Test func presenceIsTheSessionOnScreenWhileInUse() {
    #expect(Presence(shows: 7, use: .active).user == .at(7))
    let input = Date(timeIntervalSinceNow: -60)
    #expect(Presence(shows: 7, use: .away(since: input)).user == .left(input: input))
    #expect(Presence(shows: 7, use: .away(since: input)).session == nil)
    #expect(Presence(shows: nil, use: .active).session == nil)
    let idle = Presence.User.left(input: input).json["left"]?["idle_ms"]?.uint64 ?? 0
    #expect((60_000..<70_000).contains(idle))
}

private func daemon(_ rest: @escaping @Sendable (String, JSON) -> FakeTransport.Answer = FakeTransport.standard)
    -> FakeConnector
{
    FakeConnector {
        let transport = FakeTransport()
        await transport.setAnswer { type, json in
            if type == "sessions.subscribe" {
                Task { await transport.push(emptySessions) }
                return .ok(.object([:]))
            }
            return rest(type, json)
        }
        return transport
    }
}

@MainActor private func store(_ fake: FakeConnector) -> Store {
    Store(
        endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "test", device: .iphone,
        connector: fake.connector(fastLiveness), unsent: .memory)
}

private func sent(_ fake: FakeConnector, _ type: String) async -> [JSON] {
    await fake.last?.received.filter { $0.type == type }.map(\.json) ?? []
}

@Test @MainActor func presenceIsToldOnChangeAndOnEveryConnection() async throws {
    let fake = daemon()
    let store = store(fake)
    store.presence.shows = 7
    store.start()
    defer { store.stop() }
    try await until { store.link == .connected }
    store.presence.use = .active
    try await until { await sent(fake, "presence").last?["user"]?["at"]?.uint64 == 7 }
    let count = await sent(fake, "presence").count
    store.presence.use = .active
    await store.flushPresence()
    #expect(await sent(fake, "presence").count == count, "no change, nothing told")

    await fake.last?.reset()
    try await until { store.link == .connected && fake.transports.count == 2 }
    try await until { await sent(fake, "presence").last?["user"]?["at"]?.uint64 == 7 }

    store.presence.use = .away(since: .now)
    await store.flushPresence()
    #expect(await sent(fake, "presence").last?["user"]?["left"] != nil)
}

@Test @MainActor func aDeviceRegistersOnEveryConnectionAndHearsWhatIsOpenAndTheIconsNumber() async throws {
    let fake = daemon { type, _ in
        type == "devices.register"
            ? .ok(.object(["open": .array([.integer(7)]), "badge": .integer(1)])) : .ok(.object([:]))
    }
    let store = store(fake)
    var heard: [Registered] = []
    store.takeNotifications(
        .init(device: "d", address: .init(token: Data([1]), topic: "com.x", environment: .production)) {
            heard.append($0)
        })
    store.start()
    defer { store.stop() }
    try await until { heard == [Registered(open: [7], badge: 1)] }
    let request = await sent(fake, "devices.register").first
    #expect(request?["device"]?.string == "d")
    #expect(request?["address"]?["environment"]?.string == "production")
    await fake.last?.reset()
    // The same again: a push may have changed the icon meanwhile.
    try await until { heard.count == 2 }
    #expect(heard[1] == heard[0])
    await store.dropNotifications(device: "d")
    #expect(await sent(fake, "devices.unregister").count == 1)
}

@Test @MainActor func aReplyGoesWhereItsNotificationSaysAndSaysWhatCameOfIt() async throws {
    let fake = daemon { type, json in
        if json["text"] == MessageText("no").json { return .refused("it stopped") }
        // A chat's reply names the session that took the message.
        return .ok(type == "chat.send" ? .object(["session": .integer(7)]) : .object([:]))
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    // Before the connection is up, as when iOS starts the app for it.
    #expect(await store.reply(to: .chat(3, session: 7), text: "go", within: .seconds(30)) == .delivered)
    let chat = await sent(fake, "chat.send").first
    #expect(chat?["chat"]?.uint64 == 3 && chat?["mode"]?.string == SendMode.followUp.rawValue)
    #expect(await store.reply(to: .session(7), text: "no", within: .seconds(30)) == .refused("it stopped"))
    #expect(await store.approve(.session(7), question: "q1", within: .seconds(30)) == .delivered)
    let yes = await sent(fake, "session.approve").first
    #expect(yes?["session"]?.uint64 == 7 && yes?["question"]?.string == "q1")
}

/// "Needs trust" means nobody has the message: it waits, failed, and goes once when it's sent again.
@Test @MainActor func aChatsMessageStaysWhileTheChatNeedsTrust() async throws {
    let trusted = Mutex(false)
    let needed = try JSONDecoder().decode(
        JSON.self,
        from: Data(
            #"""
            {"trust_needed": {"about": "fnox", "source": "/Users/me/it's", "repository": 4, "asked": "first_time",
             "grants": ["a"], "added": ["a"], "resources": {"pi": [], "mcp_servers": []}}}
            """#.utf8))
    let fake = daemon { type, _ in
        guard type == "chat.send", !trusted.withLock({ $0 }) else {
            return .ok(type == "chat.send" ? .object(["session": .integer(7)]) : .object([:]))
        }
        return .ok(needed)
    }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    let refused = await store.reply(to: .chat(3, session: 7), text: "go", within: .seconds(30))
    guard case .refused(let why) = refused else {
        Issue.record("\(refused)")
        return
    }
    #expect(why.contains(#"`piton trust allow --fnox '/Users/me/it'\''s'`"#), "\(why)")
    let waiting = try #require(store.outbox.first)
    #expect(store.outbox.map(\.text) == ["go"])
    trusted.withLock { $0 = true }
    store.retry(waiting.id)
    try await until { store.outbox.isEmpty }
    let tried = await sent(fake, "chat.send")
    #expect(tried.count == 2 && tried.allSatisfy { $0["message_id"]?.string == waiting.id })
}

@Test @MainActor func aReplyThatCannotGoYetWaitsInTheOutboxAndAnAnswerDoesNot() async throws {
    let fake = FakeConnector { throw TransportError.closed }
    let store = store(fake)
    store.start()
    defer { store.stop() }
    #expect(await store.reply(to: .session(7), text: "go", within: .milliseconds(200)) == .waiting)
    #expect(store.outbox.map(\.text) == ["go"])
    #expect(await store.approve(.session(7), question: "q1", within: .milliseconds(200)) == .waiting)
    #expect(store.outbox.count == 1)
}
