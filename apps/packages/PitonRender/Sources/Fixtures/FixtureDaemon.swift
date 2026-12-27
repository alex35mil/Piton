import Foundation

@testable import PitonKit

/// What the fixture daemon serves: the lines it sends by itself, and its answers.
struct FixtureData: Sendable {
    /// The `daemon` line: the settings, the theme, the shortcuts.
    var daemon: JSON
    /// The `sessions` line.
    var sessions: JSON
    /// What watching a session sends, by its key: its `snapshot`, then its `context`.
    var watched: [SessionKey: [JSON]] = [:]
    /// The data a request gets, by its type.
    var replies: [String: JSON] = [:]
}

/// A daemon on the other end of a `Store`'s connection, in this process, so a screen goes through the app's own store and
/// decoding. It answers from its data, and keeps what a screen changes as far as the screen shows it: a setting takes
/// its value, a draft is saved. A request it has no answer for is refused, and said (`unanswered`).
actor FixtureDaemon: Transport {
    nonisolated let lines: AsyncThrowingStream<Data, Error>
    private let continuation: AsyncThrowingStream<Data, Error>.Continuation
    private var data: FixtureData
    /// The types of the requests it had no answer for.
    private(set) var unanswered: Set<String> = []
    /// Lines the app can't read, and why: the data is wrong, or older than the protocol.
    private(set) var undecodable: [String] = []

    init(_ data: FixtureData) {
        self.data = data
        (lines, continuation) = AsyncThrowingStream<Data, Error>.makeStream()
    }

    func send(_ line: Data) async throws {
        let request = try JSONDecoder().decode(JSON.self, from: line)
        // The hello has no id, and gets the daemon's state.
        guard let id = request["id"], let type = request["type"]?.string else {
            push(data.daemon)
            return
        }
        guard let answer = answer(type, request) else {
            unanswered.insert(type)
            push([
                "type": "reply", "id": id, "ok": false, "error": .string("the fixture daemon has no answer to \(type)"),
            ])
            return
        }
        push(["type": "reply", "id": id, "ok": true, "data": answer])
        switch type {
        case "sessions.subscribe": push(data.sessions)
        case "session.watch":
            guard let key = request["session"]?.uint64 else { return }
            for line in data.watched[SessionKey(key)] ?? [] { push(line) }
        default: break
        }
    }

    private func answer(_ type: String, _ request: JSON) -> JSON? {
        if let reply = data.replies[type] { return reply }
        switch type {
        case "sessions.subscribe", "session.watch", "session.unwatch", "presence", "session.send", "session.abort",
            "session.answer", "session.choose", "session.set_gates", "chat.set_gates", "chat.choose",
            "session.mark_unread", "session.rename", "devices.register", "devices.unregister":
            return [:]
        case "draft.save":
            guard case .string(let text)? = request["text"], !text.isEmpty else { return [:] }
            return [
                "draft": [
                    "key": request["draft"] ?? .null, "target": request["target"] ?? .null, "text": .string(text),
                    "updated_at": request["at"] ?? .null,
                ]
            ]
        case "code.highlight": return ["text": .string((request["code"]?.string ?? "") + "\n")]
        case "settings.set":
            set(request["key"], to: request["value"] ?? .null)
            return ["state": data.daemon["state"] ?? .null]
        default: return nil
        }
    }

    /// The setting's new value, in the state every screen shows.
    private func set(_ key: JSON?, to value: JSON) {
        guard case .object(var line) = data.daemon, case .object(var state)? = line["state"],
            case .array(let settings)? = state["settings"]
        else { return }
        state["settings"] = .array(
            settings.map { setting in
                guard setting["key"] == key, case .object(var changed) = setting else { return setting }
                changed["value"] = value
                return .object(changed)
            })
        line["state"] = .object(state)
        data.daemon = .object(line)
    }

    private func push(_ line: JSON) {
        // A JSON value always encodes.
        let data = try! JSONEncoder().encode(line)
        do {
            _ = try JSONDecoder().decode(Incoming.self, from: data)
        } catch {
            undecodable.append("\(line["type"]?.string ?? "line"): \(error)")
        }
        continuation.yield(data)
    }

    func close() { continuation.finish() }
    func probe(within timeout: Duration, reason: String) -> Bool { true }
    func traffic() -> Traffic { Traffic() }
}

// Fixture data is written as JSON literals.
extension JSON: ExpressibleByStringLiteral {
    public init(stringLiteral value: String) { self = .string(value) }
}
extension JSON: ExpressibleByIntegerLiteral {
    public init(integerLiteral value: Int64) { self = .integer(value) }
}
extension JSON: ExpressibleByBooleanLiteral {
    public init(booleanLiteral value: Bool) { self = .bool(value) }
}
extension JSON: ExpressibleByArrayLiteral {
    public init(arrayLiteral elements: JSON...) { self = .array(elements) }
}
extension JSON: ExpressibleByDictionaryLiteral {
    public init(dictionaryLiteral elements: (String, JSON)...) {
        self = .object(Dictionary(elements) { $1 })
    }
}
