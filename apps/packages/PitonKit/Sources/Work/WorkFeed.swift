import Foundation

/// A board or a page as the host sent it: all of it once, then what changed. The app works nothing out itself. A change that
/// doesn't follow the one before says that one was missed, and all of it is asked for again.
struct WorkFeed<Part: WorkPart>: Sendable, Equatable {
    private(set) var parts: [String: Part] = [:]
    private var revision: UInt64 = 0
    /// Whether all of it is on its way: nothing came yet, or a change was missed. What's here until then is still shown.
    private(set) var awaited = true

    /// Takes the next line; false when one before it is missing.
    mutating func receive(_ line: WorkLine<Part>) -> Bool {
        switch line {
        case .all(let revision, let parts):
            self.revision = revision
            self.parts = Dictionary(parts.map { ($0.key, $0.part) }, uniquingKeysWith: { _, last in last })
            awaited = false
        case .change(let revision, let set, let gone):
            // Until all of it comes, a change has nothing to change.
            guard !awaited else { return true }
            guard revision == self.revision + 1 else {
                awaited = true
                return false
            }
            self.revision = revision
            for key in gone { parts[key] = nil }
            for part in set { parts[part.key] = part.part }
        }
        return true
    }

    /// Another connection: its lines say nothing about these.
    mutating func expectAll() { awaited = true }
}

/// A project's board.
public struct Board: Sendable, Equatable {
    public let head: BoardHead
    /// In the user's order, whatever their columns.
    public let cards: [BoardCard]

    /// Nil until all of it is here.
    init?(_ parts: [String: BoardPart]) {
        var head: BoardHead?
        var cards: [BoardCard] = []
        for part in parts.values {
            switch part {
            case .board(let its): head = its
            case .card(let card): cards.append(card)
            }
        }
        guard let head else { return nil }
        self.head = head
        self.cards = cards.sorted { ($0.place, $0.id) < ($1.place, $1.id) }
    }

    public func cards(in column: WorkState) -> [BoardCard] {
        cards.filter { $0.column == column }
    }
}

/// An item's page.
public struct ItemPage: Sendable, Equatable {
    public let item: PageItem
    /// Oldest first, as the attempts.
    public let comments: [PageComment]
    public let attempts: [PageAttempt]
    /// By attempt and path, as the files.
    public let documents: [PageDocument]
    public let files: [PageFile]
    public let blockers: [PageBlocker]
    public let subtasks: [WorkLink]
    public let history: [PageChange]

    /// Nil until all of it is here.
    init?(_ parts: [String: ItemPagePart]) {
        var item: PageItem?
        var (comments, attempts, blockers): ([PageComment], [PageAttempt], [PageBlocker]) = ([], [], [])
        var (documents, files): ([PageDocument], [PageFile]) = ([], [])
        var (subtasks, history): ([WorkLink], [PageChange]) = ([], [])
        for part in parts.values {
            switch part {
            case .item(let its): item = its
            case .comment(let comment): comments.append(comment)
            case .attempt(let attempt): attempts.append(attempt)
            case .document(let document): documents.append(document)
            case .file(let file): files.append(file)
            case .blocker(let blocker): blockers.append(blocker)
            case .subtasks(let items): subtasks = items
            case .history(let changes): history = changes
            }
        }
        guard let item else { return nil }
        self.item = item
        self.comments = comments.sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) }
        self.attempts = attempts.sorted { $0.number < $1.number }
        self.documents = documents.sorted { ($0.attempt, $0.path) < ($1.attempt, $1.path) }
        self.files = files.sorted { ($0.attempt, $0.path) < ($1.attempt, $1.path) }
        self.blockers = blockers.sorted { ($0.name, $0.title) < ($1.name, $1.title) }
        self.subtasks = subtasks
        self.history = history
    }
}

/// What a screen shows of the user's work.
public enum WorkSubject: Sendable, Hashable {
    case board(ProjectID)
    case page(WorkItemID)
}

/// The boards and pages the screens show, as the host sent them.
struct HostWork {
    private var watchers: [WorkSubject: Int] = [:]
    private var boardFeeds: [ProjectID: WorkFeed<BoardPart>] = [:]
    private var pageFeeds: [WorkItemID: WorkFeed<ItemPagePart>] = [:]
    private(set) var boards: [ProjectID: Board] = [:]
    private(set) var pages: [WorkItemID: ItemPage] = [:]

    var watched: [WorkSubject] { Array(watchers.keys) }

    /// A screen shows `subject`: whether it's the first, so the host is asked.
    mutating func watch(_ subject: WorkSubject) -> Bool {
        watchers[subject, default: 0] += 1
        guard watchers[subject] == 1 else { return false }
        switch subject {
        case .board(let project): boardFeeds[project] = WorkFeed()
        case .page(let item): pageFeeds[item] = WorkFeed()
        }
        return true
    }

    /// A screen stopped showing it: whether it was the last, so the host is told.
    mutating func unwatch(_ subject: WorkSubject) -> Bool {
        guard let count = watchers[subject] else { return false }
        guard count <= 1 else {
            watchers[subject] = count - 1
            return false
        }
        watchers[subject] = nil
        switch subject {
        case .board(let project): (boardFeeds[project], boards[project]) = (nil, nil)
        case .page(let item): (pageFeeds[item], pages[item]) = (nil, nil)
        }
        return true
    }

    func shows(_ subject: WorkSubject) -> Bool { watchers[subject] != nil }

    /// Takes a line; what has to be asked for again, since one before it was missed.
    mutating func receive(_ update: WorkUpdate) -> WorkSubject? {
        switch update {
        case .board(let project, let line):
            guard boardFeeds[project] != nil else { return nil }
            let whole = boardFeeds[project]?.receive(line) ?? true
            boards[project] = boardFeeds[project].flatMap { Board($0.parts) }
            return whole ? nil : .board(project)
        case .page(let item, let line):
            guard pageFeeds[item] != nil else { return nil }
            let whole = pageFeeds[item]?.receive(line) ?? true
            pages[item] = pageFeeds[item].flatMap { ItemPage($0.parts) }
            return whole ? nil : .page(item)
        }
    }

    /// A new connection: all of it is asked for again, also what an earlier one refused, and what's here is shown meanwhile.
    mutating func reconnected() {
        for subject in watchers.keys {
            switch subject {
            case .board(let project): boardFeeds[project, default: WorkFeed()].expectAll()
            case .page(let item): pageFeeds[item, default: WorkFeed()].expectAll()
            }
        }
    }

    /// The host won't send `subject`.
    mutating func refused(_ subject: WorkSubject) {
        switch subject {
        case .board(let project): (boardFeeds[project], boards[project]) = (nil, nil)
        case .page(let item): (pageFeeds[item], pages[item]) = (nil, nil)
        }
    }

    /// Whether something that's shown is about to be replaced as a whole.
    var awaited: Bool {
        boardFeeds.values.contains(where: \.awaited) || pageFeeds.values.contains(where: \.awaited)
    }
}
