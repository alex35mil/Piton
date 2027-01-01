import Foundation

// Projects and workers as the creation route lists them: favorites, recent projects, a project's history and workers.
// Mirrored from the daemon: see `Protocol.swift`.

/// A project's number: what the daemon knows it by, wherever its folder is.
public typealias ProjectID = UInt64

/// A project as the daemon sends it with whatever is its: its number, its name, and its source checkout's path now.
public struct ProjectRef: Decodable, Sendable, Hashable, Identifiable {
    public let id: ProjectID
    public let name: String
    public let path: String

    public init(id: ProjectID, name: String, path: String) {
        self.id = id
        self.name = name
        self.path = path
    }
}

/// A project the apps offer: a favorite or a recent one, by its folder.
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
    public let project: ProjectRef
    /// The host that counts the project's number.
    public let host: String
    public let workflows: WorkflowsState
    public let tracker: TrackerAvailability
    public let defaults: Defaults
    /// Piton has never worked in it (no session, no chat), and its chat can start: choosing it opens its chat, not a new
    /// session's prompt.
    public let firstOpen: Bool

    enum CodingKeys: String, CodingKey {
        case host, workflows, tracker, defaults
        case firstOpen = "first_open"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        project = try ProjectRef(from: decoder)
        host = try c.decode(String.self, forKey: .host)
        workflows = try c.decode(WorkflowsState.self, forKey: .workflows)
        tracker = try c.decode(TrackerAvailability.self, forKey: .tracker)
        defaults = try c.decode(Defaults.self, forKey: .defaults)
        firstOpen = try c.decode(Bool.self, forKey: .firstOpen)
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
            project: .known(project.id, host: host), checkout: checkout, runtime: defaults.runtime, item: item,
            choice: defaults.choice, gates: defaults.gates)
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
    /// Its folder's number.
    public let id: UInt64
    public let name: String
    public let path: String
    public let label: String
    public let itemID: String?

    enum CodingKeys: String, CodingKey {
        case id, name, path, label
        case itemID = "item_id"
    }
}

/// One entry of a project's history.
public enum ProjectHistoryEntry: Sendable, Hashable, Identifiable, Decodable {
    /// When it last changed: the next page asks for older ones than the last page's oldest.
    public var updatedAt: UInt64 {
        switch self {
        case .session(_, _, _, let at, _), .archived(_, _, _, let at, _), .file(_, _, _, let at),
            .chat(_, _, _, let at, _):
            at
        }
    }

    /// The user's flag on it.
    public var flag: SessionFlag? {
        switch self {
        case .session(_, _, _, _, let flag), .archived(_, _, _, _, let flag), .chat(_, _, _, _, let flag): flag
        case .file: nil
        }
    }

    /// A stopped session, resumed by key.
    case session(key: SessionKey, title: String?, checkout: Checkout, updatedAt: UInt64, flag: SessionFlag? = nil)
    /// A session whose worker was deleted: kept, not resumable.
    case archived(key: SessionKey, title: String?, worker: String, updatedAt: UInt64, flag: SessionFlag? = nil)
    /// A pi session file no record has, resumed by its file.
    case file(file: String, title: String?, checkout: Checkout, updatedAt: UInt64)
    /// A parent's chat whose worker was deleted, with its whole conversation: restored to the list (`chat.restore`) or
    /// deleted. `updatedAt`: when it moved here.
    case chat(
        chat: ChatID, name: String, parent: SessionGroup.Kind?, updatedAt: UInt64, flag: SessionFlag? = nil)

    public var id: String {
        switch self {
        case .session(let key, _, _, _, _), .archived(let key, _, _, _, _): "session:\(key)"
        case .file(let file, _, _, _): "file:\(file)"
        case .chat(let chat, _, _, _, _): "chat:\(chat)"
        }
    }

    public var title: String? {
        switch self {
        case .session(_, let title, _, _, _), .archived(_, let title, _, _, _), .file(_, let title, _, _): title
        case .chat(_, let name, _, _, _): name
        }
    }

    private enum Keys: String, CodingKey {
        case kind, key, file, title, checkout, worker, chat, name, parent, flag
        case updatedAt = "updated_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let title = try c.decodeIfPresent(String.self, forKey: .title)
        let flag = try c.decodeIfPresent(SessionFlag.self, forKey: .flag)
        let updatedAt = try c.decode(UInt64.self, forKey: .updatedAt)
        switch try c.decode(String.self, forKey: .kind) {
        case "session":
            self = .session(
                key: try c.decode(SessionKey.self, forKey: .key), title: title,
                checkout: try c.decode(Checkout.self, forKey: .checkout), updatedAt: updatedAt, flag: flag)
        case "archived":
            self = .archived(
                key: try c.decode(SessionKey.self, forKey: .key), title: title,
                worker: try c.decode(String.self, forKey: .worker), updatedAt: updatedAt, flag: flag)
        case "file":
            self = .file(
                file: try c.decode(String.self, forKey: .file), title: title,
                checkout: try c.decode(Checkout.self, forKey: .checkout), updatedAt: updatedAt)
        case "chat":
            self = .chat(
                chat: try c.decode(ChatID.self, forKey: .chat), name: try c.decode(String.self, forKey: .name),
                parent: try c.decodeIfPresent(SessionGroup.Kind.self, forKey: .parent), updatedAt: updatedAt,
                flag: flag)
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
        public let now: Now
        public let fate: Fate
        /// The user meant to come back to it.
        public let flag: SessionFlag?
        /// Its box has a prompt that was never sent, which is lost.
        public let unsent: Bool
        public var id: SessionKey { key }
    }

    /// What a session is doing; whatever runs is stopped first.
    public enum Now: String, Decodable, Sendable {
        case starting, idle, working
        case needsInput = "needs_input"
        case stopping
        /// Nothing of it runs.
        case stopped
    }

    /// What the deletion does to a session (unless its sessions are deleted too).
    public enum Fate: String, Decodable, Sendable {
        /// Kept in the project's History.
        case archived
        /// No conversation yet: removed.
        case removed
    }

    /// A chat that runs in the worker.
    public struct Chat: Decodable, Sendable, Hashable {
        /// What the deletion does to it.
        public enum Fate: String, Decodable, Sendable {
            /// Its parent's: it moves to the project's History with the worker.
            case history
            /// The worker is nobody's: the chat stays listed.
            case stays
        }

        public let chat: ChatID
        public let name: String
        /// What its session is doing.
        public let now: Now
        public let fate: Fate
        public let flag: SessionFlag?
    }

    /// The work a worker holds that nothing else has.
    public struct Leftovers: Decodable, Sendable, Hashable {
        /// An incoming PR's review that isn't published.
        public let review: Review?
        public let changes: Found<ChangedFile>
        public let commits: Found<Commit>
    }

    /// One kind of leftovers: the first ones with how many there are in all, or why Git couldn't tell.
    public enum Found<Item: Decodable & Sendable & Hashable>: Decodable, Sendable, Hashable {
        case listed(first: [Item], total: Int)
        case unreadable(message: String)

        private enum Keys: String, CodingKey { case state, first, total, message }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .state) {
            case "listed":
                self = .listed(
                    first: try c.decode([Item].self, forKey: .first), total: try c.decode(Int.self, forKey: .total))
            case "unreadable": self = .unreadable(message: try c.decode(String.self, forKey: .message))
            case let state: throw UnknownVariant(kind: "leftovers", value: state)
            }
        }
    }

    public struct Review: Decodable, Sendable, Hashable {
        public let number: Int
        /// What isn't published: "rebase", "fix commit".
        public let work: String
    }

    public struct Commit: Decodable, Sendable, Hashable {
        public let hash: String
        public let subject: String
    }

    /// A file, or a new folder, that isn't as the last commit has it.
    public struct ChangedFile: Decodable, Sendable, Hashable {
        public enum Change: Sendable, Hashable {
            case changed, new, newFolder, deleted, conflicted
            case renamed(from: String)
        }

        public let path: String
        public let change: Change

        private enum Keys: String, CodingKey { case path, change, from }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            path = try c.decode(String.self, forKey: .path)
            switch try c.decode(String.self, forKey: .change) {
            case "changed": change = .changed
            case "new": change = .new
            case "new_folder": change = .newFolder
            case "deleted": change = .deleted
            case "conflicted": change = .conflicted
            case "renamed": change = .renamed(from: try c.decode(String.self, forKey: .from))
            case let change: throw UnknownVariant(kind: "file change", value: change)
            }
        }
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
        public let leftovers: Leftovers
        public var id: String { worker.path }
    }

    public let worker: Worker
    public let sessions: [Session]
    public let chat: Chat?
    public let leftovers: Leftovers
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
    /// Its project: kept with what the device hasn't sent yet (`UnsentWork`), whose format this is part of.
    /// `Store.project(_:)` finds its name and folder.
    public var project: DraftProject
    public var checkout: CheckoutChoice
    public var runtime: SessionRuntime
    public var item: SessionItem?
    /// The model and thinking level it launches with; unchosen ones are pi's defaults.
    public var choice: ModelChoice
    /// Which workflow gates wait for the user.
    public var gates: Gates

    public init(
        project: DraftProject, checkout: CheckoutChoice = .newWorker, runtime: SessionRuntime = .sandbox,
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
