import Foundation

// The project's agents as a message references them: `agents.list` and `agent.find` replies. Mirrored from the daemon: see
// `Protocol.swift` (`cli/src/messages/agents.rs`, `cli/src/daemon/search.rs`).

/// An agent by its identity: a chat, or a session that isn't a chat's.
public enum AgentAddress: Codable, Sendable, Hashable {
    case chat(ChatID)
    case session(SessionKey)

    private enum CodingKeys: String, CodingKey { case kind, chat, session }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "chat": self = .chat(try c.decode(ChatID.self, forKey: .chat))
        case "session": self = .session(try c.decode(SessionKey.self, forKey: .session))
        case let kind: throw UnknownVariant(kind: "agent address", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .chat(let chat):
            try c.encode("chat", forKey: .kind)
            try c.encode(chat, forKey: .chat)
        case .session(let session):
            try c.encode("session", forKey: .kind)
            try c.encode(session, forKey: .session)
        }
    }

    var json: JSON {
        switch self {
        case .chat(let chat): .object(["kind": .string("chat"), "chat": .integer(Int64(chat))])
        case .session(let session): .object(["kind": .string("session"), "session": .integer(Int64(session))])
        }
    }
}

/// One agent a message in a prompt box can reference.
public struct ListedAgent: Decodable, Sendable, Hashable {
    public enum Kind: String, Decodable, Sendable, Hashable {
        case projectChat = "project_chat"
        /// An Epic's or a parent Task's chat.
        case parentChat = "parent_chat"
        /// A session at the project's source.
        case thread
        case session
    }

    public enum State: String, Decodable, Sendable, Hashable {
        case working, idle, stopped
    }

    public let address: AgentAddress
    public let kind: Kind
    public let name: String
    public let item: SessionItem?
    /// The name of the worker its session is in.
    public let worker: String?
    public let state: State

    public init(
        address: AgentAddress, kind: Kind, name: String, item: SessionItem? = nil, worker: String? = nil, state: State
    ) {
        self.address = address
        self.kind = kind
        self.name = name
        self.item = item
        self.worker = worker
        self.state = state
    }
}

/// `agents.list`'s reply: chats first, then threads and sessions.
struct AgentList: Decodable {
    let agents: [ListedAgent]
}

/// A session, and where it's found: a search result's, or a referenced agent's.
public struct FoundSession: Decodable, Sendable, Hashable {
    /// The session to read it in, running or not.
    public let session: SessionKey
    public let place: SearchResult.Place
    public let title: String?
    /// The project's source checkout; nil for the Assistant.
    public let project: String?

    public init(session: SessionKey, place: SearchResult.Place, title: String?, project: String?) {
        self.session = session
        self.place = place
        self.title = title
        self.project = project
    }
}

/// `agent.find`'s reply: nil once it was deleted.
struct FoundAgent: Decodable {
    let found: FoundSession?
}
