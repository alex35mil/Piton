import Foundation

// The user's work: a project's board, an item's page, search, and the changes the user makes. The host decides every name,
// place, and choice; the app draws them.
// Mirrored from the daemon: see `Protocol.swift`.

/// An item of the user's work, by its number on the host. (`ItemID` is a conversation's.)
public typealias WorkItemID = UInt64
public typealias AttemptID = UInt64
public typealias CommentID = UInt64
public typealias DocumentID = UInt64

/// Where an item stands, and its column on the board.
public enum WorkState: String, Codable, Sendable, Hashable, CaseIterable {
    case backlog, todo
    case inProgress = "in_progress"
    case done, canceled
}

/// How far an attempt at an item is.
public enum AttemptStage: String, Codable, Sendable, Hashable {
    case planning, implementing, ready, kept, dropped
}

/// What a Task is.
public enum TaskKind: String, Codable, Sendable, Hashable, CaseIterable {
    case feature, bugfix, refactor, chore, research, audit
}

/// What an item is.
public enum WorkKind: Sendable, Hashable {
    /// Nil until someone says what it is.
    case task(TaskKind?)
    case epic
    /// Of someone else's pull request.
    case review
}

extension WorkKind: Decodable {
    private enum Keys: String, CodingKey { case type, work }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "task": self = .task(try c.decodeIfPresent(TaskKind.self, forKey: .work))
        case "epic": self = .epic
        case "review": self = .review
        case let type: throw UnknownVariant(kind: "work kind", value: type)
        }
    }
}

/// An item as others name it.
public struct WorkLink: Decodable, Sendable, Hashable, Identifiable {
    public let id: WorkItemID
    public let name: String
    public let title: String
    public let state: WorkState
}

public struct WorkPriority: Decodable, Sendable, Hashable {
    /// Its place among the project's, 1 the most urgent.
    public let place: Int
    /// Nil when the project's settings have no such Priority any more.
    public let name: String?
}

/// What there is to choose from in a project, and the words for it.
public struct WorkChoices: Decodable, Sendable, Hashable {
    public struct Named<ID: Decodable & Sendable & Hashable>: Decodable, Sendable, Hashable, Identifiable {
        public let id: ID
        public let name: String
    }

    public struct LabelGroup: Decodable, Sendable, Hashable {
        public let key: String
        /// An item takes only one of them.
        public let one: Bool
        /// An item should have one.
        public let required: Bool
        public let names: [String]
    }

    /// The states, in a board's order.
    public let columns: [Named<WorkState>]
    public let stages: [Named<AttemptStage>]
    /// By name, the most urgent first.
    public let priorities: [String]
    public let taskLabels: [LabelGroup]
    public let epicLabels: [LabelGroup]

    enum CodingKeys: String, CodingKey {
        case columns, stages, priorities
        case taskLabels = "task_labels"
        case epicLabels = "epic_labels"
    }
}

// MARK: Lists in parts

/// One part of a board or a page: what it says, under a key that stays its own.
public protocol WorkPart: Decodable, Sendable, Hashable {}

/// A part with its key, as it's sent.
public struct KeyedPart<Part: WorkPart>: Decodable, Sendable, Hashable {
    public let key: String
    public let part: Part

    private enum Keys: String, CodingKey { case key }

    public init(from decoder: Decoder) throws {
        key = try decoder.container(keyedBy: Keys.self).decode(String.self, forKey: .key)
        part = try Part(from: decoder)
    }
}

/// A line about a board or a page.
public enum WorkLine<Part: WorkPart>: Sendable, Hashable {
    /// All of it, as of `revision`.
    case all(revision: UInt64, parts: [KeyedPart<Part>])
    /// What turns the revision before `revision` into it: the parts that are new or different, and the keys of those that
    /// are gone.
    case change(revision: UInt64, set: [KeyedPart<Part>], gone: [String])

    private enum Keys: String, CodingKey { case revision, parts, set, gone }

    init(all decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        self = .all(
            revision: try c.decode(UInt64.self, forKey: .revision),
            parts: try c.decode([KeyedPart<Part>].self, forKey: .parts))
    }

    init(change decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        self = .change(
            revision: try c.decode(UInt64.self, forKey: .revision),
            set: try c.decode([KeyedPart<Part>].self, forKey: .set), gone: try c.decode([String].self, forKey: .gone))
    }
}

/// What a line is about.
public enum WorkUpdate: Sendable, Hashable {
    case board(ProjectID, WorkLine<BoardPart>)
    case page(WorkItemID, WorkLine<ItemPagePart>)
}

private enum PartKeys: String, CodingKey { case part, items, changes }

// MARK: The board

public enum BoardPart: WorkPart {
    case board(BoardHead)
    case card(BoardCard)

    public init(from decoder: Decoder) throws {
        switch try decoder.container(keyedBy: PartKeys.self).decode(String.self, forKey: .part) {
        case "board": self = .board(try BoardHead(from: decoder))
        case "card": self = .card(try BoardCard(from: decoder))
        case let part: throw UnknownVariant(kind: "board part", value: part)
        }
    }
}

/// What a board has besides its cards.
public struct BoardHead: Decodable, Sendable, Hashable {
    public let project: ProjectRef
    public let choices: WorkChoices
    /// Why nothing on it can be changed now.
    public let locked: String?
}

/// An item on its project's board.
public struct BoardCard: Decodable, Sendable, Hashable, Identifiable {
    public struct Subtasks: Decodable, Sendable, Hashable {
        public let done: Int
        public let total: Int
    }

    public let id: WorkItemID
    public let name: String
    /// Its page on the tracker.
    public let url: String?
    public let title: String
    public let kind: WorkKind
    public let column: WorkState
    /// Its place in the user's order, one for the whole board: compared as text.
    public let place: String
    /// How far the work on it is, while Piton works on it.
    public let stage: AttemptStage?
    public let priority: WorkPriority?
    public let labels: [String]
    public let parent: WorkItemID?
    /// The names of what it waits for now.
    public let waitsFor: [String]
    public let subtasks: Subtasks?
    /// Two versions of something of it wait for the user's choice.
    public let asks: Bool
    /// The columns it can be moved to.
    public let moves: [WorkState]

    enum CodingKeys: String, CodingKey {
        case id, name, url, title, kind, column, place, stage, priority, labels, parent, subtasks, asks, moves
        case waitsFor = "waits_for"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(WorkItemID.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        url = try c.decodeIfPresent(String.self, forKey: .url)
        title = try c.decode(String.self, forKey: .title)
        kind = try c.decode(WorkKind.self, forKey: .kind)
        column = try c.decode(WorkState.self, forKey: .column)
        place = try c.decode(String.self, forKey: .place)
        stage = try c.decodeIfPresent(AttemptStage.self, forKey: .stage)
        priority = try c.decodeIfPresent(WorkPriority.self, forKey: .priority)
        labels = try c.decodeIfPresent([String].self, forKey: .labels) ?? []
        parent = try c.decodeIfPresent(WorkItemID.self, forKey: .parent)
        waitsFor = try c.decodeIfPresent([String].self, forKey: .waitsFor) ?? []
        subtasks = try c.decodeIfPresent(Subtasks.self, forKey: .subtasks)
        asks = try c.decodeIfPresent(Bool.self, forKey: .asks) ?? false
        moves = try c.decode([WorkState].self, forKey: .moves)
    }
}

// MARK: An item's page

public enum ItemPagePart: WorkPart {
    case item(PageItem)
    case comment(PageComment)
    case attempt(PageAttempt)
    case document(PageDocument)
    case file(PageFile)
    case blocker(PageBlocker)
    case subtasks([WorkLink])
    case history([PageChange])

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: PartKeys.self)
        switch try c.decode(String.self, forKey: .part) {
        case "item": self = .item(try PageItem(from: decoder))
        case "comment": self = .comment(try PageComment(from: decoder))
        case "attempt": self = .attempt(try PageAttempt(from: decoder))
        case "document": self = .document(try PageDocument(from: decoder))
        case "file": self = .file(try PageFile(from: decoder))
        case "blocker": self = .blocker(try PageBlocker(from: decoder))
        case "subtasks": self = .subtasks(try c.decode([WorkLink].self, forKey: .items))
        case "history": self = .history(try c.decode([PageChange].self, forKey: .changes))
        case let part: throw UnknownVariant(kind: "page part", value: part)
        }
    }
}

/// What an agent wrote a text with.
public struct WrittenWith: Decodable, Sendable, Hashable {
    public let harness: String
    public let model: String
}

public struct PageItem: Decodable, Sendable, Hashable {
    /// What the user can do with it.
    public struct Can: Decodable, Sendable, Hashable {
        public let moves: [WorkState]
        public let takeParent: Bool
        public let takeSubtasks: Bool
        /// Say that the work goes on although something blocks it.
        public let waive: Bool

        enum CodingKeys: String, CodingKey {
            case moves, waive
            case takeParent = "take_parent"
            case takeSubtasks = "take_subtasks"
        }
    }

    public let id: WorkItemID
    public let project: ProjectRef
    public let name: String
    /// Its number in Piton, also when it goes by another name.
    public let number: String
    public let url: String?
    public let title: String
    public let text: String
    /// Nil for the user's own words.
    public let writtenWith: WrittenWith?
    public let kind: WorkKind
    public let state: WorkState
    public let stage: AttemptStage?
    public let priority: WorkPriority?
    public let labels: [String]
    /// The keys of the label groups it should still have one of.
    public let missingLabels: [String]?
    public let parent: WorkLink?
    /// Unix milliseconds, as the others.
    public let createdAt: Int64
    public let updatedAt: Int64
    public let closedAt: Int64?
    public let choices: WorkChoices
    public let can: Can
    /// Why it can't be changed now.
    public let locked: String?

    enum CodingKeys: String, CodingKey {
        case id, project, name, number, url, title, text, kind, state, stage, priority, labels, parent, choices, can
        case locked
        case writtenWith = "written_with"
        case missingLabels = "missing_labels"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case closedAt = "closed_at"
    }
}

public struct PageComment: Decodable, Sendable, Hashable, Identifiable {
    public enum Author: Sendable, Hashable {
        case user
        case agent(WrittenWith)
        /// Someone on the tracker.
        case person(name: String)
    }

    public let id: CommentID
    public let author: Author
    public let text: String
    public let createdAt: Int64
    public let editedAt: Int64?
    /// Whether the user can edit it.
    public let editable: Bool

    enum CodingKeys: String, CodingKey {
        case id, author, text, editable
        case createdAt = "created_at"
        case editedAt = "edited_at"
    }
}

extension PageComment.Author: Decodable {
    private enum Keys: String, CodingKey { case type, name }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "user": self = .user
        case "agent": self = .agent(try WrittenWith(from: decoder))
        case "person": self = .person(name: try c.decode(String.self, forKey: .name))
        case let type: throw UnknownVariant(kind: "comment author", value: type)
        }
    }
}

public struct PageAttempt: Decodable, Sendable, Hashable, Identifiable {
    /// Something of its work folder that isn't saved, and why.
    public struct Problem: Decodable, Sendable, Hashable {
        /// Nil: it's about the whole folder.
        public let path: String?
        public let message: String
    }

    public let id: AttemptID
    /// Its number in the item, from 1.
    public let number: Int
    public let stage: AttemptStage
    /// The branch that's only its own.
    public let branch: String?
    public let inParts: Bool
    public let deliveries: [PageDelivery]
    public let startedAt: Int64
    public let endedAt: Int64?
    public let problems: [Problem]?

    enum CodingKeys: String, CodingKey {
        case id, number, stage, branch, deliveries, problems
        case inParts = "in_parts"
        case startedAt = "started_at"
        case endedAt = "ended_at"
    }
}

public struct PageDelivery: Decodable, Sendable, Hashable {
    public enum State: Sendable, Hashable {
        case open, submitted
        case merged(commit: String?, at: Int64)
        case dropped
    }

    public struct PullRequest: Decodable, Sendable, Hashable {
        public let number: Int
        public let url: String
        public let title: String
        /// Nil until it's read.
        public let state: SessionContext.PullState?
        public let checks: SessionContext.Checks?
    }

    /// Its place in its attempt, from 1.
    public let position: Int
    /// What a part does.
    public let title: String?
    public let branch: String
    public let target: String
    public let state: State
    public let pullRequests: [PullRequest]

    enum CodingKeys: String, CodingKey {
        case position, title, branch, target, state
        case pullRequests = "pull_requests"
    }
}

extension PageDelivery.State: Decodable {
    private enum Keys: String, CodingKey { case type, commit, at }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "open": self = .open
        case "submitted": self = .submitted
        case "merged":
            self = .merged(
                commit: try c.decodeIfPresent(String.self, forKey: .commit), at: try c.decode(Int64.self, forKey: .at))
        case "dropped": self = .dropped
        case let type: throw UnknownVariant(kind: "delivery state", value: type)
        }
    }
}

public struct PageDocument: Decodable, Sendable, Hashable, Identifiable {
    /// A version that clashes with the shown one.
    public struct Conflict: Decodable, Sendable, Hashable, Identifiable {
        public enum Found: String, Decodable, Sendable {
            /// The file has it.
            case folder
            /// An edit in an app or with a tool.
            case edit
        }

        public let id: UInt64
        /// The revision both started from.
        public let base: Int?
        public let theirs: Int
        public let found: Found
        public let foundAt: Int64

        enum CodingKeys: String, CodingKey {
            case id, base, theirs, found
            case foundAt = "found_at"
        }
    }

    public let id: DocumentID
    public let attempt: AttemptID
    /// Below the attempt's folder: `plan.md`.
    public let path: String
    /// The revision it shows.
    public let shown: Int
    public let conflicts: [Conflict]?
    public let removedAt: Int64?

    enum CodingKeys: String, CodingKey {
        case id, attempt, path, shown, conflicts
        case removedAt = "removed_at"
    }
}

public struct PageFile: Decodable, Sendable, Hashable {
    public let attempt: AttemptID
    public let path: String
    /// Names what's in it, which is asked for by it.
    public let content: String
    public let size: Int
    public let at: Int64
    public let removedAt: Int64?

    enum CodingKeys: String, CodingKey {
        case attempt, path, content, size, at
        case removedAt = "removed_at"
    }
}

/// What blocks an item: another item, or an issue on the tracker that isn't one.
public enum BlockedBy: Codable, Sendable, Hashable {
    case item(WorkItemID)
    case issue(String)

    private enum Keys: String, CodingKey { case item, issue }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        if let item = try c.decodeIfPresent(WorkItemID.self, forKey: .item) {
            self = .item(item)
        } else {
            self = .issue(try c.decode(String.self, forKey: .issue))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .item(let item): try c.encode(item, forKey: .item)
        case .issue(let issue): try c.encode(issue, forKey: .issue)
        }
    }

    var json: JSON {
        switch self {
        case .item(let item): .object(["item": .integer(Int64(item))])
        case .issue(let issue): .object(["issue": .string(issue)])
        }
    }
}

public struct PageBlocker: Decodable, Sendable, Hashable {
    public enum Hold: String, Decodable, Sendable {
        case waits
        /// Open, and the user said to go on.
        case waived
        case finished
    }

    /// Whether Piton still hears of an issue that isn't an item.
    public enum Followed: String, Decodable, Sendable {
        case read, gone, disconnected
    }

    public let by: BlockedBy
    public let name: String
    public let title: String
    /// Its project's name, when that's another one.
    public let project: String?
    public let url: String?
    public let hold: Hold
    public let followed: Followed?
}

/// One entry of an item's history.
public struct PageChange: Decodable, Sendable, Hashable {
    public enum Became: Sendable, Hashable {
        case state(WorkState)
        case stage(attempt: AttemptID, AttemptStage)
    }

    public enum Mover: String, Decodable, Sendable {
        case user, agent, tracker, piton
    }

    public let became: Became
    public let by: Mover
    public let at: Int64
}

extension PageChange.Became: Decodable {
    private enum Keys: String, CodingKey { case type, state, attempt, stage }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "state": self = .state(try c.decode(WorkState.self, forKey: .state))
        case "stage":
            self = .stage(
                attempt: try c.decode(AttemptID.self, forKey: .attempt), try c.decode(AttemptStage.self, forKey: .stage)
            )
        case let type: throw UnknownVariant(kind: "history entry", value: type)
        }
    }
}

// MARK: Search, and what's read by itself

/// An item a search found.
public struct FoundWork: Decodable, Sendable, Hashable, Identifiable {
    public let id: WorkItemID
    public let project: ProjectRef
    public let name: String
    public let title: String
    public let kind: WorkKind
    public let state: WorkState
}

struct FoundWorkList: Decodable {
    let items: [FoundWork]
}

/// One of a document's revisions, without its text.
public struct DocumentRevision: Decodable, Sendable, Hashable, Identifiable {
    public enum Writer: Sendable, Hashable {
        case user
        case agent(WrittenWith)
        /// Found in the file: an agent's, or the user's in an editor.
        case folder
        /// Two versions, merged.
        case piton
    }

    public let number: Int
    public let by: Writer
    public let at: Int64

    public var id: Int { number }
}

extension DocumentRevision.Writer: Decodable {
    private enum Keys: String, CodingKey { case type }

    public init(from decoder: Decoder) throws {
        switch try decoder.container(keyedBy: Keys.self).decode(String.self, forKey: .type) {
        case "user": self = .user
        case "agent": self = .agent(try WrittenWith(from: decoder))
        case "folder": self = .folder
        case "piton": self = .piton
        case let type: throw UnknownVariant(kind: "revision writer", value: type)
        }
    }
}

struct DocumentRevisionList: Decodable {
    let revisions: [DocumentRevision]
}

/// An attempt's scratch files, which the user can remove once its item is finished. Piton has no copy of them.
public struct RemovableScratch: Codable, Sendable, Hashable {
    /// Which folder it is on the host's disk. It goes back as it came: only what the user saw is removed.
    public let folder: String
    public let files: Int
    public let bytes: Int64
}

struct RemovableScratchReply: Decodable {
    let scratch: RemovableScratch?
}

/// A piece of a document or a file, and how long all of it is.
struct ContentPiece: Decodable {
    let data: Data
    let size: Int
}
