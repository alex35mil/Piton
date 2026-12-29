import Foundation

// Searching what was said: every session's messages (`sessions.search`), and one conversation's (`conversation.find`,
// `conversation.locate`). Mirrored from the daemon: see `Protocol.swift`.

/// Whose message it is.
public enum MessageRole: String, Codable, Sendable, Hashable {
    case user, agent
}

/// A message by its role and time: what names it in any view of its session (an item's id is one view's).
public struct MessageRef: Codable, Sendable, Hashable {
    public let role: MessageRole
    /// Unix milliseconds.
    public let at: Int64

    public init(role: MessageRole, at: Int64) {
        self.role = role
        self.at = at
    }
}

extension Item {
    /// What names it as a searched message; nil for what isn't searched.
    public var message: MessageRef? {
        switch self {
        case .user(let item): item.timestamp.map { MessageRef(role: .user, at: $0) }
        case .assistant(let item): item.timestamp.map { MessageRef(role: .agent, at: $0) }
        case .tool, .summary, .notice, .run, .other, .rotation, .carryOver, .agentMessage: nil
        }
    }
}

/// What a search of every session found.
public struct SearchResults: Decodable, Sendable, Hashable {
    /// Newest first.
    public let results: [SearchResult]
    /// The words that were looked for: what's marked in a result's message.
    public let words: [String]
    /// There are more than these.
    public let more: Bool
    /// The host is still reading sessions: searching again may find more.
    public let reading: Bool

    public init(results: [SearchResult], words: [String], more: Bool, reading: Bool) {
        self.results = results
        self.words = words
        self.more = more
        self.reading = reading
    }
}

/// One message of a session.
public struct SearchResult: Decodable, Sendable, Hashable, Identifiable {
    /// The session to read it in, running or not.
    public let session: SessionKey
    public let place: Place
    public let title: String?
    /// The project's source checkout; nil for the Assistant.
    public let project: String?
    public let message: MessageRef
    /// Its text around the match, on one line.
    public let text: String

    /// Where its session is found.
    public enum Place: Sendable, Hashable {
        /// The session list has it.
        case session
        /// The list has its chat.
        case chat(ChatID)
        /// Its worker was deleted: it's only to be read.
        case archived
        /// A pi file no session has; `resumable`: its checkout is still there.
        case file(String, resumable: Bool)
    }

    public var found: FoundSession { FoundSession(session: session, place: place, title: title, project: project) }

    public var id: String { "\(session):\(message.role.rawValue):\(message.at)" }

    public init(
        session: SessionKey, place: Place, title: String?, project: String?, message: MessageRef, text: String
    ) {
        self.session = session
        self.place = place
        self.title = title
        self.project = project
        self.message = message
        self.text = text
    }

    private enum Keys: String, CodingKey { case session, place, title, project, text }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        session = try c.decode(SessionKey.self, forKey: .session)
        place = try c.decode(Place.self, forKey: .place)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        project = try c.decodeIfPresent(String.self, forKey: .project)
        message = try MessageRef(from: decoder)
        text = try c.decode(String.self, forKey: .text)
    }
}

extension SearchResult.Place: Decodable {
    private enum Keys: String, CodingKey { case kind, chat, file, resumable }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "session": self = .session
        case "chat": self = .chat(try c.decode(ChatID.self, forKey: .chat))
        case "archived": self = .archived
        case "file":
            self = .file(
                try c.decode(String.self, forKey: .file), resumable: try c.decode(Bool.self, forKey: .resumable))
        case let kind: throw UnknownVariant(kind: "search result place", value: kind)
        }
    }
}

/// An item of a conversation that has the text Find looks for, and how many times.
public struct FindMatch: Decodable, Sendable, Hashable {
    public let item: ItemID
    public let count: Int

    public init(item: ItemID, count: Int) {
        self.item = item
        self.count = count
    }
}

/// `conversation.find`'s reply: the matches, oldest first.
struct FindReply: Decodable {
    let matches: [FindMatch]
}

/// `conversation.locate`'s reply: nil when the conversation doesn't have the message.
struct LocateReply: Decodable {
    let item: ItemID?
}
