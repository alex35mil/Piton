import Foundation

/// What the user changes about their work.
public enum WorkChange: Codable, Sendable, Hashable {
    public enum NewKind: Codable, Sendable, Hashable {
        case task(TaskKind?)
        case epic
    }

    public struct NewItem: Codable, Sendable, Hashable {
        public var project: ProjectID
        public var kind: NewKind
        public var title: String
        public var text: String
        public var state: WorkState
        /// Its place among the project's Priorities, from 1.
        public var priority: Int?
        public var parent: WorkItemID?
        public var labels: [String]

        public init(
            project: ProjectID, kind: NewKind, title: String, text: String = "", state: WorkState,
            priority: Int? = nil, parent: WorkItemID? = nil, labels: [String] = []
        ) {
            self.project = project
            self.kind = kind
            self.title = title
            self.text = text
            self.state = state
            self.priority = priority
            self.parent = parent
            self.labels = labels
        }
    }

    /// New words, and the ones they were written from. The host puts them together with what changed meanwhile.
    public struct Words: Codable, Sendable, Hashable {
        public var from: String
        public var to: String
        /// The user wrote all of it anew, so none of it is an agent's any more.
        public var anew: Bool

        public init(from: String, to: String, anew: Bool = false) {
            self.from = from
            self.to = to
            self.anew = anew
        }
    }

    public enum Side: String, Codable, Sendable, Hashable { case above, below }

    /// Two versions of a document as the user saw them.
    public struct SeenConflict: Codable, Sendable, Hashable {
        public var id: UInt64
        public var shown: Int
        public var theirs: Int

        public init(id: UInt64, shown: Int, theirs: Int) {
            self.id = id
            self.shown = shown
            self.theirs = theirs
        }
    }

    case add(NewItem)
    case title(WorkItemID, Words)
    case text(WorkItemID, Words)
    case kind(WorkItemID, TaskKind)
    case state(WorkItemID, WorkState)
    case priority(WorkItemID, Int?)
    case parent(WorkItemID, WorkItemID?)
    case addLabel(WorkItemID, String)
    case removeLabel(WorkItemID, String)
    /// Right above or below another item.
    case place(WorkItemID, Side, WorkItemID)
    case comment(WorkItemID, String)
    case editComment(CommentID, Words)
    case block(WorkItemID, by: WorkItemID)
    case unblock(WorkItemID, by: BlockedBy)
    /// The work goes on although something blocks it.
    case waive(WorkItemID)
    /// `base` is the revision the text was written from; nil for a new document.
    case editDocument(attempt: AttemptID, path: String, base: Int?, text: String)
    /// The user's choice between two versions, or a text of their own.
    case settleDocument(attempt: AttemptID, seen: SeenConflict, text: String)
}

extension WorkChange {
    /// It as a request carries it.
    var json: JSON {
        func number(_ value: UInt64) -> JSON { .integer(Int64(value)) }
        func optional(_ value: Int?) -> JSON { value.map { .integer(Int64($0)) } ?? .null }
        func make(_ type: String, _ fields: [String: JSON]) -> JSON {
            .object(fields.merging(["type": .string(type)]) { own, _ in own })
        }
        func written(_ words: Words) -> [String: JSON] {
            ["from": .string(words.from), "to": .string(words.to), "anew": .bool(words.anew)]
        }
        switch self {
        case .add(let new):
            let kind: [String: JSON] =
                switch new.kind {
                case .task(let work): ["type": .string("task"), "work": work.map { .string($0.rawValue) } ?? .null]
                case .epic: ["type": .string("epic")]
                }
            return make(
                "add",
                [
                    "project": number(new.project), "kind": .object(kind), "title": .string(new.title),
                    "text": .string(new.text), "state": .string(new.state.rawValue),
                    "priority": optional(new.priority), "parent": new.parent.map(number) ?? .null,
                    "labels": .array(new.labels.map(JSON.string)),
                ])
        case .title(let item, let words):
            return make("title", written(words).merging(["item": number(item)]) { own, _ in own })
        case .text(let item, let words):
            return make("text", written(words).merging(["item": number(item)]) { own, _ in own })
        case .kind(let item, let work):
            return make("kind", ["item": number(item), "work": .string(work.rawValue)])
        case .state(let item, let to):
            return make("state", ["item": number(item), "to": .string(to.rawValue)])
        case .priority(let item, let place):
            return make("priority", ["item": number(item), "place": optional(place)])
        case .parent(let item, let parent):
            return make("parent", ["item": number(item), "parent": parent.map(number) ?? .null])
        case .addLabel(let item, let label):
            return make("add_label", ["item": number(item), "label": .string(label)])
        case .removeLabel(let item, let label):
            return make("remove_label", ["item": number(item), "label": .string(label)])
        case .place(let item, let side, let other):
            return make(
                "place", ["item": number(item), "side": .string(side.rawValue), "other": number(other)])
        case .comment(let item, let text):
            return make("comment", ["item": number(item), "text": .string(text)])
        case .editComment(let comment, let words):
            return make("edit_comment", written(words).merging(["comment": number(comment)]) { own, _ in own })
        case .block(let item, let by):
            return make("block", ["item": number(item), "by": number(by)])
        case .unblock(let item, let by):
            return make("unblock", ["item": number(item), "by": by.json])
        case .waive(let item):
            return make("waive", ["item": number(item)])
        case .editDocument(let attempt, let path, let base, let text):
            return make(
                "edit_document",
                ["attempt": number(attempt), "path": .string(path), "base": optional(base), "text": .string(text)])
        case .settleDocument(let attempt, let seen, let text):
            let seen: [String: JSON] = [
                "id": number(seen.id), "shown": .integer(Int64(seen.shown)), "theirs": .integer(Int64(seen.theirs)),
            ]
            return make(
                "settle_document", ["attempt": number(attempt), "seen": .object(seen), "text": .string(text)])
        }
    }
}

/// Why the host didn't take a change. Nothing of it was applied.
public struct WorkRefusal: Error, Codable, Sendable, Hashable {
    /// What's there now and what the user wrote, when both changed the same lines.
    public struct Versions: Codable, Sendable, Hashable {
        public let now: String
        public let yours: String
    }

    public let message: String
    public let versions: Versions?

    public init(message: String, versions: Versions? = nil) {
        self.message = message
        self.versions = versions
    }

    /// The refusal in a change's `reply`; nil when it was applied.
    init?(reply: JSON) {
        guard let refused = reply["refused"] else { return nil }
        message = reply["message"]?.string ?? ""
        if let now = refused["now"]?.string, let yours = refused["yours"]?.string {
            versions = Versions(now: now, yours: yours)
        } else {
            versions = nil
        }
    }
}

/// A change the host hasn't confirmed: kept on the device and sent until it answers, always under the same `id`, by which
/// the host applies it once.
public struct UnsentChange: Codable, Sendable, Equatable, Identifiable {
    public enum State: Codable, Sendable, Equatable {
        case sending
        /// It waits for the user: to send it again, or to drop it.
        case refused(WorkRefusal)
    }

    public let id: String
    /// The host its items are on: another one has others under their numbers.
    public let host: String
    public let change: WorkChange
    public internal(set) var state: State

    public init(id: String, host: String, change: WorkChange, state: State = .sending) {
        self.id = id
        self.host = host
        self.change = change
        self.state = state
    }
}
