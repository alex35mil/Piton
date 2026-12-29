import Foundation

// What a prompt box offers after a `/`. Mirrored from the daemon: see `Protocol.swift`.

/// The prompt box something is listed for: a session's (live: its pi says; a first run not launched: its project's), a
/// chat's (its live session's pi, else where it runs), or a new session's, by its target.
public enum PromptPlace: Sendable, Hashable {
    case session(SessionKey)
    case chat(ChatID)
    case target(DraftTarget)

    /// The request field that says which.
    var field: (name: String, value: JSON) {
        switch self {
        case .session(let key): ("session", .integer(Int64(key)))
        case .chat(let chat): ("chat", .integer(Int64(chat)))
        case .target(let target): ("target", target.json)
        }
    }
}

/// A command the prompt takes at the start of a message.
public struct PromptCommand: Codable, Sendable, Hashable {
    public enum Kind: String, Codable, Sendable, Hashable {
        /// An extension's command.
        case command
        /// A prompt template.
        case prompt
        case skill
    }

    /// What follows the `/`.
    public let name: String
    public let description: String?
    public let kind: Kind

    public init(name: String, description: String? = nil, kind: Kind) {
        self.name = name
        self.description = description
        self.kind = kind
    }
}

/// What `commands.list` replies: in pi's order.
struct CommandList: Decodable {
    let commands: [PromptCommand]
}
