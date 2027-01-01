import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

/// A host with one message in session 7, which has the text; its answers to Find wait for `answer`.
private actor FindHost: Transport {
    nonisolated let lines: AsyncThrowingStream<Data, Error>
    private let continuation: AsyncThrowingStream<Data, Error>.Continuation
    /// The searches not answered yet, by request id.
    private(set) var asked: [JSON] = []
    private(set) var searches = 0

    init() {
        (lines, continuation) = AsyncThrowingStream<Data, Error>.makeStream()
    }

    func send(_ line: Data) async throws {
        let request = try JSONDecoder().decode(JSON.self, from: line)
        guard let type = request["type"]?.string, let id = request["id"] else { return }
        switch type {
        case "conversation.find":
            searches += 1
            asked.append(id)
            return
        case "session.watch":
            try push([
                "type": .string("snapshot"), "session": .integer(7), "view": .integer(1), "seq": .integer(0),
                "first_id": .integer(4), "has_more": .bool(false), "state": .null,
                "items": .array([
                    .object([
                        "type": .string("user"), "id": .integer(4), "timestamp": .integer(1),
                        "content": .string("the firewall"),
                    ])
                ]),
            ])
        case "sessions.subscribe":
            try push([
                "type": .string("sessions"), "sessions": .array([]), "drafts": .array([]),
                "draft_revision": .integer(0), "groups": .array([]),
            ])
        default: break
        }
        try reply(id, [:])
    }

    /// Answers the searches asked so far.
    func answer() throws {
        for id in asked {
            try reply(id, ["matches": .array([.object(["item": .integer(4), "count": .integer(2)])])])
        }
        asked = []
    }

    private func reply(_ id: JSON, _ data: [String: JSON]) throws {
        try push(["type": .string("reply"), "id": id, "ok": .bool(true), "data": .object(data)])
    }

    private func push(_ line: [String: JSON]) throws {
        continuation.yield(try JSONEncoder().encode(JSON.object(line)))
    }

    func close() async { continuation.finish() }
    func probe(within timeout: Duration, reason: String) async -> Bool { true }
    func traffic() async -> Traffic { Traffic() }
}

@MainActor
private func until(_ holds: () async -> Bool) async throws {
    for _ in 0..<500 {
        if await holds() { return }
        try await Task.sleep(for: .milliseconds(10))
    }
    Issue.record("never held")
}

/// Messages that arrive before the host's first answer don't take the list's way to the match, nor put the search off;
/// they're looked in after it, and that moves nothing.
@MainActor
@Test func messagesArrivingDuringASearchLeaveItsJump() async throws {
    let host = FindHost()
    let store = Store(
        endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "test", device: .mac,
        connector: Connector(liveness: Liveness()) { _ in host }, unsent: .memory)
    store.start()
    defer { store.stop() }
    store.watch(7, as: .stopped)
    try await until { store.models[7]?.items.count == 1 }

    let model = FindBarModel(store: store, session: 7)
    model.open()
    model.text = "firewall"
    model.messagesArrived()
    try await until { await host.searches == 1 }
    model.messagesArrived()
    #expect(model.matches == nil)
    try await host.answer()
    try await until { model.matches?.visits == 1 }
    #expect(model.find.summary == "2 of 2")

    // Then what arrived is looked in, once.
    try await until { await host.searches == 2 }
    try await host.answer()
    try await until { model.find.phase == .found(model.find.matches!) }
    #expect(model.matches?.visits == 1, "the list stays where it is")
}
