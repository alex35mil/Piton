import Foundation

@testable import PitonKit

/// What the fixture daemon serves: the lines it sends by itself, and its answers.
struct FixtureData: Sendable {
    /// The `daemon` line: the settings, the theme, the shortcuts.
    var daemon: JSON
    /// The `sessions` line.
    var sessions: JSON
    /// The drafts of the `drafts` line.
    var drafts: [JSON] = []
    /// What watching a session sends, by its key: its `snapshot`, then its `context`.
    var watched: [SessionKey: [JSON]] = [:]
    /// The data a request gets, by its type.
    var replies: [String: JSON] = [:]
    /// Why a request is refused, by its type: what a screen shows of a failure.
    var refusals: [String: String] = [:]
    /// The types of the requests that are never answered: what a screen shows while it waits.
    var held: Set<String> = []
    /// The mockups' HTML, by their variant's place.
    var pages: [String] = []
    /// What the agent does with the comments once they're sent: the `sessions` line and the `previews.list` answer from then on.
    var answered: Answered?

    struct Answered: Sendable {
        let sessions: JSON
        let previews: JSON
    }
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
        if data.held.contains(type) { return }
        if let refusal = data.refusals[type] {
            push(["type": "reply", "id": id, "ok": false, "error": .string(refusal)])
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
        case "sessions.subscribe":
            push(["type": "drafts", "drafts": .array(data.drafts), "revision": 0])
            push(data.sessions)
        case "session.watch":
            guard let key = request["session"]?.uint64 else { return }
            for line in data.watched[SessionKey(key)] ?? [] { push(line) }
        case "comments.send":
            guard let answered = data.answered else { return }
            data.sessions = answered.sessions
            data.replies["previews.list"] = answered.previews
            push(data.sessions)
        default: break
        }
    }

    private func answer(_ type: String, _ request: JSON) -> JSON? {
        if type.hasPrefix("comment") { return comment(type, request) }
        if let reply = data.replies[type] { return reply }
        switch type {
        case "sessions.subscribe", "session.watch", "session.unwatch", "presence", "session.send", "session.abort",
            "session.answer", "session.choose", "session.set_gates", "chat.set_gates", "chat.choose",
            "session.mark_unread", "session.rename", "devices.register", "devices.unregister":
            return [:]
        case "draft.save":
            guard let text = request["text"], text.array?.isEmpty == false else {
                return ["gone": ["draft": request["draft"] ?? .null], "revision": 1]
            }
            return [
                "draft": [
                    "key": request["draft"] ?? .null, "target": request["target"] ?? .null, "text": text,
                    "updated_at": request["at"] ?? .null,
                ],
                "revision": 1,
            ]
        case "conversation.find": return ["matches": .array(matches(request))]
        case "conversation.locate": return ["item": located(request)]
        case "code.highlight": return ["text": .string((request["code"]?.string ?? "") + "\n")]
        case "preview.page":
            guard let variant = request["variant"]?.uint64, data.pages.indices.contains(Int(variant)) else {
                return nil
            }
            return ["data": .string(Data(data.pages[Int(variant)].utf8).base64EncodedString())]
        case "settings.set":
            set(request["key"], to: request["value"] ?? .null)
            return ["state": data.daemon["state"] ?? .null]
        default: return nil
        }
    }

    /// Keeps what the user does to the comments of the preview a request names, as `previews.list` lists them.
    private func comment(_ type: String, _ request: JSON) -> JSON? {
        guard let previews = data.replies["previews.list"]?["previews"]?.array else { return nil }
        var answer: JSON = [:]
        let changed = previews.map { preview -> JSON in
            guard preview["id"] == request["preview"], case .object(var fields) = preview else { return preview }
            var comments = preview["comments"]?.array ?? []
            switch type {
            case "comment.add":
                let number = (comments.compactMap { $0["number"]?.uint64 }.max() ?? 0) + 1
                answer = ["number": .integer(Int64(number))]
                comments.append([
                    "number": .integer(Int64(number)), "revision": request["revision"] ?? .null,
                    "variant": request["variant"] ?? .null, "size": request["size"] ?? .null,
                    "target": request["target"] ?? .null, "text": request["text"] ?? .null, "at": 1,
                    "state": ["kind": "draft"],
                ])
            case "comment.delete": comments.removeAll { $0["number"] == request["number"] }
            default:
                comments = comments.map { comment in
                    guard case .object(var changed) = comment else { return comment }
                    if type == "comment.edit", comment["number"] == request["number"] {
                        changed["text"] = request["text"]
                    }
                    if type == "comments.send", comment["state"]?["kind"] == .string("draft") {
                        changed["state"] = ["kind": "sent", "at": 1]
                    }
                    return .object(changed)
                }
            }
            fields["comments"] = .array(comments)
            return .object(fields)
        }
        data.replies["previews.list"] = ["previews": .array(changed)]
        return answer
    }

    /// The messages of the conversation a request is about, as its watch sends them.
    private func messages(_ request: JSON) -> [(id: JSON, message: MessageRef, text: String)] {
        guard let key = request["session"]?.uint64,
            let items = data.watched[SessionKey(key)]?.lazy.compactMap({ $0["items"]?.array }).first
        else { return [] }
        return items.compactMap { item in
            let roles = ["user": MessageRole.user, "assistant": .agent]
            guard let role = item["type"]?.string.flatMap({ roles[$0] }), let id = item["id"],
                let at = item["timestamp"]?.uint64
            else { return nil }
            let text = (item["content"]?.array ?? []).compactMap { $0["text"]?.string }.joined(separator: "\n\n")
            return (id, MessageRef(role: role, at: Int64(at)), text)
        }
    }

    /// Where a text, or a search's words, is: a message has every word.
    private func matches(_ request: JSON) -> [JSON] {
        let words = (request["words"]?.array ?? []).compactMap(\.string)
        let sought = request["text"]?.string.map(TextMatcher.phrase) ?? .words(words)
        return messages(request).compactMap { id, _, text in
            guard words.allSatisfy({ !TextMatcher.words([$0]).ranges(in: text).isEmpty }) else { return nil }
            let count = sought.ranges(in: text).count
            return count == 0 ? nil : ["item": id, "count": .integer(Int64(count))]
        }
    }

    private func located(_ request: JSON) -> JSON {
        messages(request).first {
            $0.message.role.rawValue == request["role"]?.string && UInt64($0.message.at) == request["at"]?.uint64
        }?.id ?? .null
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
