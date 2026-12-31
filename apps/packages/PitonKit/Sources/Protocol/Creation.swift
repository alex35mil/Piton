import Foundation

// Creating a session: how the prompt is sent, the repository's trust question, and the outcome.
// Mirrored from the daemon: see `Protocol.swift`.

public enum SendMode: String, Sendable, Codable {
    /// A prompt when idle; a follow-up while the agent works.
    case prompt
    case steer
    case followUp = "follow_up"
}

/// What the user's trust lets in: the question the apps ask before a project's first session.
public struct TrustNeeded: Sendable, Hashable, Decodable {
    public enum Subject: String, Sendable, Decodable {
        /// A project's repository.
        case repository
        /// The settings of a folder above the project that are in a Git repository: whether they're the user's own.
        case folder
        /// The files in a Git repository that fnox loads: where the user's secrets go, and what fnox runs.
        case fnox
    }

    public let about: Subject
    /// The source checkout the decision is kept for (workers share it), the folder, or the workspace fnox's files are for.
    public let source: String
    /// Every granting entry of its settings, one line each.
    public let grants: [String]
    /// The grants the user hasn't trusted yet (all of them when never asked).
    public let added: [String]
    public let resources: Resources

    public struct Resources: Sendable, Hashable, Decodable {
        /// pi's project files present in the checkout (`.pi/extensions`, …).
        public let pi: [String]
        /// The servers its `.piton/` adds.
        public let mcpServers: [String]

        private enum Keys: String, CodingKey {
            case pi
            case mcpServers = "mcp_servers"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            pi = try c.decode([String].self, forKey: .pi)
            mcpServers = try c.decode([String].self, forKey: .mcpServers)
        }

        public init(pi: [String], mcpServers: [String]) {
            self.pi = pi
            self.mcpServers = mcpServers
        }
    }

    /// Whether `grant` is one the user hasn't trusted, while others were (worth marking as new).
    public func isNew(_ grant: String) -> Bool {
        added.count < grants.count && added.contains(grant)
    }

    public init(
        about: Subject, source: String, grants: [String], added: [String], resources: Resources
    ) {
        self.about = about
        self.source = source
        self.grants = grants
        self.added = added
        self.resources = resources
    }
}

/// The user's answer to the trust question.
public enum TrustDecision: String, Sendable {
    case trusted
    case declined
}

/// What creating a session came to: a session (a draft, or running its steps when submitted at once), the parent's chat
/// the first prompt went to (the daemon decided the item is an Epic's or a parent Task's), or the repository's trust
/// question first.
public enum CreateOutcome: Sendable, Hashable {
    case created(SessionEntry)
    case chat(ChatID)
    case trustNeeded(TrustNeeded)

    /// The created session; throws when the repository needed trust or the prompt went to a chat (for callers that
    /// create only where nothing is left to decide, such as tests in a scratch checkout).
    public func session() throws -> SessionEntry {
        switch self {
        case .created(let entry): entry
        case .chat(let chat): throw Connection.RequestError.refused("it started in chat \(chat)")
        case .trustNeeded(let needed): throw Connection.RequestError.refused("\(needed.source) needs your trust first")
        }
    }

    /// The created session's key; nil when the repository needed trust or the prompt went to a chat.
    public var created: SessionKey? {
        switch self {
        case .created(let entry): entry.key
        case .chat, .trustNeeded: nil
        }
    }
}
