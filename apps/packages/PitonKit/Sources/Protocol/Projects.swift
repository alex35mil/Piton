import Foundation

// Projects and workers as the creation route lists them: favorites, recent projects, a project's history and workers.
// Mirrored from the daemon: see `Protocol.swift`.

/// A project the apps offer: a favorite or a recent one.
public struct ProjectEntry: Decodable, Sendable, Hashable, Identifiable {
    public let path: String
    public let name: String
    /// nil when sessions can start there; else why not.
    public let unavailable: String?

    public var id: String { path }

    /// A project offered as it is: one chosen from the folder tree (the host checks it when it opens).
    public init(path: String, name: String) {
        self.path = path
        self.name = name
        self.unavailable = nil
    }

    private enum Keys: String, CodingKey { case path, name, state, reason }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        path = try c.decode(String.self, forKey: .path)
        name = try c.decode(String.self, forKey: .name)
        switch try c.decode(String.self, forKey: .state) {
        case "available": unavailable = nil
        case "unavailable": unavailable = try c.decode(String.self, forKey: .reason)
        case let state: throw UnknownVariant(kind: "project state", value: state)
        }
    }
}

/// A project chosen for a new session: the repository's trust question first, or what the flow does next.
public enum ProjectOpen: Sendable, Hashable, Decodable {
    case trustNeeded(TrustNeeded)
    case ready(OpenedProject)

    private enum Keys: String, CodingKey { case state, needed, project }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .state) {
        case "trust_needed": self = .trustNeeded(try c.decode(TrustNeeded.self, forKey: .needed))
        case "ready": self = .ready(try c.decode(OpenedProject.self, forKey: .project))
        case let state: throw UnknownVariant(kind: "project open", value: state)
        }
    }
}

/// What the new-session flow knows about a chosen project, decided by the host under the trust the user gave.
public struct OpenedProject: Decodable, Sendable, Hashable {
    public let path: String
    public let name: String
    public let workflows: WorkflowsState
    public let tracker: TrackerAvailability
    public let defaults: Defaults
    /// Piton has never worked in it (no session, no chat): choosing it opens its chat, not a new session's prompt.
    public let firstOpen: Bool

    enum CodingKeys: String, CodingKey {
        case path, name, workflows, tracker, defaults
        case firstOpen = "first_open"
    }

    public struct Defaults: Decodable, Sendable, Hashable {
        public let checkout: CheckoutChoice
        public let runtime: SessionRuntime
        public let choice: ModelChoice
        /// Which workflow gates wait for the user, from `[sessions.defaults.gates]`.
        public let gates: Gates
    }

    public func prompt(in checkout: CheckoutChoice, item: SessionItem? = nil) -> NewSession {
        NewSession(
            project: path, checkout: checkout, runtime: defaults.runtime, item: item, choice: defaults.choice,
            gates: defaults.gates)
    }
}

public enum WorkflowsState: String, Decodable, Sendable {
    case off
    case notSetUp = "not_set_up"
    case ready
}

public enum TrackerAvailability: String, Decodable, Sendable {
    case none
    case available
}

public struct Projects: Decodable, Sendable, Hashable {
    public let favorites: [ProjectEntry]
    public let recent: [ProjectEntry]
}

/// A project's clone, for the new-session sheet.
public struct ProjectWorker: Decodable, Sendable, Hashable, Identifiable {
    public let name: String
    public let path: String
    public let label: String
    public let itemID: String?

    public var id: String { path }

    enum CodingKeys: String, CodingKey {
        case name, path, label
        case itemID = "item_id"
    }
}

/// One entry of a project's history.
public enum ProjectHistoryEntry: Sendable, Hashable, Identifiable, Decodable {
    /// When it last changed: the next page asks for older ones than the last page's oldest.
    public var updatedAt: UInt64 {
        switch self {
        case .session(_, _, _, let at), .archived(_, _, _, let at), .file(_, _, _, let at), .chat(_, _, _, let at): at
        }
    }

    /// A stopped session, resumed by key.
    case session(key: SessionKey, title: String?, checkout: Checkout, updatedAt: UInt64)
    /// A session whose worker was deleted: kept, not resumable.
    case archived(key: SessionKey, title: String?, worker: String, updatedAt: UInt64)
    /// A pi session file no record has, resumed by its file.
    case file(file: String, title: String?, checkout: Checkout, updatedAt: UInt64)
    /// A parent's chat whose worker was deleted, with its whole conversation: restored to the list (`chat.restore`) or
    /// deleted. `updatedAt`: when it moved here.
    case chat(chat: ChatID, name: String, parent: SessionGroup.Kind?, updatedAt: UInt64)

    public var id: String {
        switch self {
        case .session(let key, _, _, _), .archived(let key, _, _, _): "session:\(key)"
        case .file(let file, _, _, _): "file:\(file)"
        case .chat(let chat, _, _, _): "chat:\(chat)"
        }
    }

    public var title: String? {
        switch self {
        case .session(_, let title, _, _), .archived(_, let title, _, _), .file(_, let title, _, _): title
        case .chat(_, let name, _, _): name
        }
    }

    private enum Keys: String, CodingKey {
        case kind, key, file, title, checkout, worker, chat, name, parent
        case updatedAt = "updated_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let title = try c.decodeIfPresent(String.self, forKey: .title)
        let updatedAt = try c.decode(UInt64.self, forKey: .updatedAt)
        switch try c.decode(String.self, forKey: .kind) {
        case "session":
            self = .session(
                key: try c.decode(SessionKey.self, forKey: .key), title: title,
                checkout: try c.decode(Checkout.self, forKey: .checkout), updatedAt: updatedAt)
        case "archived":
            self = .archived(
                key: try c.decode(SessionKey.self, forKey: .key), title: title,
                worker: try c.decode(String.self, forKey: .worker), updatedAt: updatedAt)
        case "file":
            self = .file(
                file: try c.decode(String.self, forKey: .file), title: title,
                checkout: try c.decode(Checkout.self, forKey: .checkout), updatedAt: updatedAt)
        case "chat":
            self = .chat(
                chat: try c.decode(ChatID.self, forKey: .chat), name: try c.decode(String.self, forKey: .name),
                parent: try c.decodeIfPresent(SessionGroup.Kind.self, forKey: .parent), updatedAt: updatedAt)
        case let kind: throw UnknownVariant(kind: "history entry", value: kind)
        }
    }
}

/// What deleting a worker does, for the confirmation: every session in it with what happens to it, the work the worker
/// would lose, and, for a parent's worker, its children's workers deleted with it. `seen` goes back with the deletion.
public struct WorkerDeleteCheck: Decodable, Sendable, Hashable {
    public struct Worker: Decodable, Sendable, Hashable {
        public let name: String
        public let path: String
        public let label: String?
    }

    public struct Session: Decodable, Sendable, Hashable, Identifiable {
        public let key: SessionKey
        public let title: String?
        public let fate: Fate
        public var id: SessionKey { key }
    }

    /// What the deletion does to a session (unless all its sessions are deleted).
    public enum Fate: String, Decodable, Sendable {
        /// Its pi runs: it stops, then is archived.
        case stops
        /// Kept in the project's History.
        case archived
        /// No conversation yet: removed.
        case removed
    }

    /// The parent's chat that runs in the worker: it moves to the project's History with it.
    public struct Chat: Decodable, Sendable, Hashable {
        public let chat: ChatID
        public let name: String
    }

    /// A child's worker, deleted with its parent's.
    public struct Child: Decodable, Sendable, Hashable, Identifiable {
        public let worker: Worker
        /// Its item's reference (`#12`).
        public let reference: String?
        /// Its item isn't Done or Canceled: its work may not be finished.
        public let unfinished: Bool
        public let sessions: [Session]
        public let chat: Chat?
        public let leftovers: [String]
        public var id: String { worker.path }
    }

    public let worker: Worker
    public let sessions: [Session]
    public let chat: Chat?
    /// Uncommitted changes and unpushed commits.
    public let leftovers: [String]
    public let children: [Child]
    public let seen: JSON
}

/// What the host says about deleting a worker, before the user confirms it.
public enum WorkerDeleteReply: Decodable, Sendable, Hashable {
    case ready(WorkerDeleteCheck)
    /// It's being deleted already.
    case deleting
    /// There's no such worker any more.
    case gone

    private enum Keys: String, CodingKey { case state }

    public init(from decoder: Decoder) throws {
        switch try decoder.container(keyedBy: Keys.self).decode(String.self, forKey: .state) {
        case "ready": self = .ready(try WorkerDeleteCheck(from: decoder))
        case "deleting": self = .deleting
        case "gone": self = .gone
        case let state: throw UnknownVariant(kind: "worker deletion", value: state)
        }
    }
}

/// What a confirmed deletion came to: accepted, or refused with a reason to show (`changed`: check again).
public enum WorkerDeleteOutcome: Sendable, Hashable {
    /// It goes on at the host, shown in the session list; or the worker was gone already.
    case accepted
    /// The worker changed since the check: show the confirmation again.
    case changed
    case refused(String)
}

/// A page of a project's stopped sessions, newest first.
public struct ProjectHistory: Decodable, Sendable, Hashable {
    public let sessions: [ProjectHistoryEntry]
    public let hasMore: Bool

    enum CodingKeys: String, CodingKey {
        case sessions
        case hasMore = "has_more"
    }
}

/// Where a new session runs.
public enum CheckoutChoice: Sendable, Hashable, Codable {
    case source
    case newWorker
    /// An existing worker, by name.
    case worker(String)

    private enum Keys: String, CodingKey { case kind, name }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "source": self = .source
        case "new_worker": self = .newWorker
        case "worker": self = .worker(try c.decode(String.self, forKey: .name))
        case let kind: throw UnknownVariant(kind: "new session checkout", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .source: try c.encode("source", forKey: .kind)
        case .newWorker: try c.encode("new_worker", forKey: .kind)
        case .worker(let name):
            try c.encode("worker", forKey: .kind)
            try c.encode(name, forKey: .name)
        }
    }
}

/// A session not created yet: its project and choices, as a new-session draft holds them.
public struct NewSession: Sendable, Hashable {
    public var project: String
    public var checkout: CheckoutChoice
    public var runtime: SessionRuntime
    public var item: SessionItem?
    /// The model and thinking level it launches with; unchosen ones are pi's defaults.
    public var choice: ModelChoice
    /// Which workflow gates wait for the user.
    public var gates: Gates

    public init(
        project: String, checkout: CheckoutChoice = .newWorker, runtime: SessionRuntime = .sandbox,
        item: SessionItem? = nil,
        choice: ModelChoice = .defaults,
        gates: Gates = .defaults
    ) {
        self.project = project
        self.checkout = checkout
        self.runtime = runtime
        self.item = item
        self.choice = choice
        self.gates = gates
    }

    public var target: DraftTarget { .newSession(self) }
}
