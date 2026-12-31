import Foundation

// The chats' wire types: each chat in the session list (`chats`), its scope, and the `chat.*` requests' replies.
// Mirrored from the daemon: see `Protocol.swift` and "Chats" in docs/design.md.

/// A chat's identity.
public typealias ChatID = UInt64

/// What a chat is for: Piton itself, a project, or an Epic or parent Task of a project.
public enum ChatScope: Codable, Sendable, Hashable {
    case app
    /// A project, by its source checkout.
    case project(source: String)
    /// An Epic or parent Task, by its project's source checkout and its item.
    case parent(source: String, item: SessionItem)

    private enum Keys: String, CodingKey { case kind, source, item }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "app": self = .app
        case "project": self = .project(source: try c.decode(String.self, forKey: .source))
        case "parent":
            self = .parent(
                source: try c.decode(String.self, forKey: .source), item: try c.decode(SessionItem.self, forKey: .item))
        case let kind: throw UnknownVariant(kind: "chat scope", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .app: try c.encode("app", forKey: .kind)
        case .project(let source):
            try c.encode("project", forKey: .kind)
            try c.encode(source, forKey: .source)
        case .parent(let source, let item):
            try c.encode("parent", forKey: .kind)
            try c.encode(source, forKey: .source)
            try c.encode(item, forKey: .item)
        }
    }

    var json: JSON {
        // Encoding a plain value can't fail.
        (try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(self))) ?? .null
    }

    /// The project's source checkout; nil for the Assistant.
    public var project: String? {
        switch self {
        case .app: nil
        case .project(let source), .parent(let source, _): source
        }
    }

    /// Whether the chat runs a chain of sessions it rotates (the Assistant's and a project's), and so can be cleared. A
    /// parent's keeps one session.
    public var rotates: Bool {
        switch self {
        case .app, .project: true
        case .parent: false
        }
    }
}

/// What the user chose for a chat's models: the configured default, followed as it changes, or a whole choice of the
/// chat's own.
public enum ChatModels: Codable, Sendable, Hashable {
    case `default`
    case own(ModelChoice)

    private enum Keys: String, CodingKey { case kind, choice }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "default": self = .default
        case "own": self = .own(try c.decode(ModelChoice.self, forKey: .choice))
        case let kind: throw UnknownVariant(kind: "chat models", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .default: try c.encode("default", forKey: .kind)
        case .own(let choice):
            try c.encode("own", forKey: .kind)
            try c.encode(choice, forKey: .choice)
        }
    }

    var json: JSON {
        // Encoding a plain value can't fail.
        (try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(self))) ?? .null
    }
}

/// A chat's models as the daemon shows them: what's chosen, and what the configured default is now.
public struct ChatModelsView: Codable, Sendable, Hashable {
    public let chosen: ChatModels
    public let `default`: ModelChoice

    public init(chosen: ChatModels, default: ModelChoice) {
        self.chosen = chosen
        self.default = `default`
    }

    /// A chat that follows a default naming nothing: pi's.
    public static let piDefault = ChatModelsView(chosen: .default, default: .defaults)

    /// The models its next conversation runs with.
    public var choice: ModelChoice {
        switch chosen {
        case .default: self.default
        case .own(let choice): choice
        }
    }

    /// The default an edit starts from, while the chat follows it: sent with the edit, so a default that changed since isn't
    /// kept as the user's own choice.
    public var followed: ModelChoice? {
        switch chosen {
        case .default: self.default
        case .own: nil
        }
    }

    /// The choice an edit in its running session starts from: whole, so changing one part keeps the others as they're
    /// shown, with the model and level pi runs with now (the default may have changed since).
    public func choice(running model: ModelOption?, thinking: ThinkingLevel?) -> ModelChoice {
        var choice = choice
        if let model { choice.model = .exact(model.ref) }
        if let thinking { choice.thinking = thinking }
        return choice
    }
}

/// A chat as the session list carries it: its scope, the name to show, its session while it has one, and when its
/// conversation last moved.
public struct ChatEntry: Decodable, Sendable, Hashable, Identifiable {
    public let chat: ChatID
    public let scope: ChatScope
    /// What the apps call it, as the daemon names it ("Assistant", "kiddo's agent", a parent's title).
    public let name: String
    /// A parent's chat's kind (Epic or parent Task); nil for the others, and for a parent nothing has said the kind of.
    public let parentKind: SessionGroup.Kind?
    /// The session running it; nil before its first message.
    public internal(set) var session: SessionEntry?
    /// Unix milliseconds of its newest message, across its sessions; nil before its first.
    public let messageAt: UInt64?
    /// A project chat whose project is a favorite: the sidebar lists the project even with nothing running.
    public let favorite: Bool
    /// A parent's chat's gates: which wait for the user in the parent's own work (the ones the user chose, else the
    /// configured defaults with shipping waiting). Nil for the Assistant's and a project's chat: they drive no work of their own.
    public let gates: Gates?
    /// The models its sessions run with: its own, kept across them, or the configured default, followed.
    public let models: ChatModelsView

    public var id: ChatID { chat }

    enum CodingKeys: String, CodingKey {
        case chat, scope, name, session, favorite, gates, models
        case parentKind = "parent"
        case messageAt = "message_at"
    }

    public init(
        chat: ChatID, scope: ChatScope, name: String, parentKind: SessionGroup.Kind? = nil,
        session: SessionEntry? = nil, messageAt: UInt64? = nil, favorite: Bool = false, gates: Gates? = nil,
        models: ChatModelsView = .piDefault
    ) {
        self.chat = chat
        self.scope = scope
        self.name = name
        self.parentKind = parentKind
        self.session = session
        self.messageAt = messageAt
        self.favorite = favorite
        self.gates = gates
        self.models = models
    }

    /// Its session's live state, while it runs.
    public var live: LiveSession? { session?.live }

    /// Whether something happened in it the user hasn't seen.
    public var unread: Bool { session?.unread == true }
    /// The user's flag on it, until they clear it.
    public var flag: SessionFlag? { session?.flag }
}

/// How a chat's agent writes to its memory (`[chats.*] memory.write_mode`).
public enum MemoryWriteMode: String, Codable, Sendable {
    /// Saves what it judges worth keeping, without telling the user.
    case autonomous
    /// Saves what the user states outright and says so; asks before saving a guess.
    case saveExplicit = "save-explicit"
    /// Asks before every save.
    case alwaysAsk = "always-ask"
    /// Never writes: only the user edits memory.
    case manual
}

/// Where a memory entry came from: the user, or the agent from one of the chat's sessions.
public enum MemorySource: Codable, Sendable, Hashable {
    case user
    /// The agent saved it from `turn` of the pi file `file` (its name).
    case session(file: String, turn: UInt32)

    private enum Keys: String, CodingKey { case kind, file, turn }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "user": self = .user
        case "session":
            self = .session(
                file: try c.decode(String.self, forKey: .file), turn: try c.decode(UInt32.self, forKey: .turn))
        case let kind: throw UnknownVariant(kind: "memory source", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .user: try c.encode("user", forKey: .kind)
        case .session(let file, let turn):
            try c.encode("session", forKey: .kind)
            try c.encode(file, forKey: .file)
            try c.encode(turn, forKey: .turn)
        }
    }
}

/// One entry of a chat's essential memory.
public struct MemoryEntry: Codable, Sendable, Hashable, Identifiable {
    public let id: UInt32
    public let text: String
    public let source: MemorySource
    /// Unix milliseconds of its last change.
    public let at: UInt64

    public init(id: UInt32, text: String, source: MemorySource, at: UInt64) {
        self.id = id
        self.text = text
        self.source = source
        self.at = at
    }
}

/// A chat's essential memory as the daemon shows it: its entries, its size against its budget (estimated tokens), the
/// agent's write mode, and a warning past the budget.
public struct MemoryView: Codable, Sendable, Hashable {
    public let entries: [MemoryEntry]
    public let size: UInt32
    public let budget: UInt32
    public let writeMode: MemoryWriteMode
    public let warning: String?

    enum CodingKeys: String, CodingKey {
        case entries, size, budget, warning
        case writeMode = "write_mode"
    }

    public init(
        entries: [MemoryEntry], size: UInt32, budget: UInt32, writeMode: MemoryWriteMode, warning: String? = nil
    ) {
        self.entries = entries
        self.size = size
        self.budget = budget
        self.writeMode = writeMode
        self.warning = warning
    }
}

/// A change to one memory entry, as the user.
public enum MemoryChange: Sendable, Hashable {
    case add(text: String)
    case replace(id: UInt32, text: String)
    case remove(id: UInt32)

    var json: JSON {
        switch self {
        case .add(let text): .object(["kind": .string("add"), "text": .string(text)])
        case .replace(let id, let text):
            .object(["kind": .string("replace"), "id": .integer(Int64(id)), "text": .string(text)])
        case .remove(let id): .object(["kind": .string("remove"), "id": .integer(Int64(id))])
        }
    }
}

/// The exchange a memory entry came from: one turn of an earlier session.
public struct MemoryExchange: Codable, Sendable, Hashable {
    public let turn: UInt32
    /// The user message's time, Unix milliseconds.
    public let at: UInt64
    public let user: String
    public let assistant: String
}

/// What `chat.send` answers: the session it went to, or the project's trust question first (the first message only).
public enum ChatSent: Decodable, Sendable, Hashable {
    /// `at` is the point of the session's view whose state shows the message (`SentMessage.delivered`); nil when the
    /// message created the chat's session (its first prompt, not a send).
    case session(SessionKey, at: ResumePoint?)
    case trustNeeded(TrustNeeded)

    private enum Keys: String, CodingKey {
        case session
        case trustNeeded = "trust_needed"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        if let needed = try c.decodeIfPresent(TrustNeeded.self, forKey: .trustNeeded) {
            self = .trustNeeded(needed)
        } else {
            self = .session(try c.decode(SessionKey.self, forKey: .session), at: nil)
        }
    }
}
