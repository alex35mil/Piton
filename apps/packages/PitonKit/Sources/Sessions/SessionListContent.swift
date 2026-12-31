import Foundation

/// A row of the session list that opens something.
public enum SessionListRow: Sendable, Hashable {
    case session(SessionKey)
    case chat(ChatID)
    /// A session not created yet, by its draft's key.
    case draft(String)
}

/// What the session list shows, top to bottom: its projects, and each one's rows. The one place that decides it: the
/// list draws this, and the keys move through its `order`. A filter leaves the projects and rows it matches; a parent that
/// doesn't match stays over a child that does, for where that belongs, and isn't in the `order`.
public struct SessionListContent: Sendable, Hashable {
    public struct Project: Sendable, Hashable, Identifiable {
        public let group: ProjectGroup
        /// The project's chat, its threads under it: a stopped one only while it's unread or flagged, then it's in History.
        public let chatLines: [GroupLine]
        public let drafts: [Draft]
        /// Its groups and the sessions in none.
        public let rows: [Row]
        /// The fold for its stopped sessions; nil without any, and while a filter is on: it lists what it matches.
        public let fold: Fold?
        /// How many of its rows the filter shows, and how many it has; nil with none on.
        public let filtered: Count?

        public var id: ProjectID { group.id }

        /// The rows that open something, top to bottom.
        var order: [SessionListRow] {
            chatLines.compactMap(\.row) + drafts.map { .draft($0.key) } + rows.flatMap(\.listRows)
        }
    }

    /// A session in no group, or a group as the lines the list draws.
    public enum Row: Sendable, Hashable, Identifiable {
        case session(SessionEntry)
        case group(id: String, lines: [GroupLine])

        public var id: String {
            switch self {
            case .session(let session): ProjectRow.id(ofSession: session.key)
            case .group(let id, _): id
            }
        }
    }

    /// A project's stopped sessions, behind one row: not the flagged ones, which the user means to come back to.
    public struct Fold: Sendable, Hashable {
        public let count: Int
        /// How many of them are unread.
        public let unread: Int
        public let unfolded: Bool
    }

    public struct Count: Sendable, Hashable {
        public let shown: Int
        public let total: Int
    }

    /// What a filter leaves of the list, and what it hides that the user may want to know of.
    public struct Filtered: Sendable, Hashable {
        public let count: Count
        public let hiddenUnread: Int
        public let hiddenNeedingInput: Int
    }

    public let projects: [Project]
    /// Nil with no filter on.
    public let filtered: Filtered?
    /// The rows the filter matches.
    private let matches: Set<SessionListRow>
    /// The row that stays though it doesn't match: the open one, until another opens.
    public let kept: SessionListRow?

    /// `unfolded`: the projects whose stopped sessions show. `shipped`: how groups' shipped sessions do with no filter on;
    /// what a filter lists is whole. `keeping`: the open row, which stays when it stops matching.
    public init(
        _ projects: [ProjectGroup], unfolded: Set<ProjectID>, shipped: ShippedCards,
        filter: SessionFilter = SessionFilter(),
        keeping: SessionListRow? = nil, now: Date = .now, calendar: Calendar = .current
    ) {
        guard filter.isOn else {
            self.projects = projects.map { Project($0, unfolded: unfolded.contains($0.id), shipped: shipped) }
            filtered = nil
            matches = []
            kept = nil
            return
        }
        let facts = Self.facts(projects, now: now, calendar: calendar)
        let matches = Set(facts.filter(filter.keeps).map(\.row))
        let kept = keeping.flatMap { open in
            !matches.contains(open) && facts.contains { $0.row == open } ? open : nil
        }
        let shown = { (row: SessionListRow) in matches.contains(row) || row == kept }
        let byProject = Dictionary(grouping: facts, by: \.project.id)
        let hidden = facts.filter { !shown($0.row) }
        self.projects = projects.compactMap { project in
            let own = byProject[project.id] ?? []
            let count = Count(shown: own.count { shown($0.row) }, total: own.count)
            return count.shown == 0 ? nil : Project(project, showing: shown, count: count)
        }
        filtered = Filtered(
            count: Count(shown: facts.count - hidden.count, total: facts.count),
            hiddenUnread: hidden.count(where: \.unread), hiddenNeedingInput: hidden.count(where: \.needsInput))
        self.matches = matches
        self.kept = kept
    }

    /// The rows that open something and match, top to bottom.
    public var order: [SessionListRow] { projects.flatMap(\.order).filter { !isContext($0) } }

    /// Whether `row` matches the filter; any does with none on.
    public func matches(_ row: SessionListRow) -> Bool { filtered == nil || matches.contains(row) }

    /// Whether `row` is only there for the matching ones under it.
    public func isContext(_ row: SessionListRow) -> Bool { !matches(row) && row != kept }

    /// The pile `session` is in, covered or expanded; nil when it's in none.
    public func pile(holding session: SessionKey) -> ShippedPile? {
        projects.lazy.flatMap(\.rows).flatMap(\.lines).compactMap(\.pile).first { $0.sessions.contains(session) }
    }

    /// The id of `row` in the list, which it scrolls to; nil when it isn't there.
    public func id(of row: SessionListRow) -> String? {
        switch row {
        case .session(let key): ProjectRow.id(ofSession: key)
        case .draft(let key): key
        case .chat:
            projects.lazy.flatMap { $0.chatLines + $0.rows.flatMap(\.lines) }.first { $0.row == row }?.id
        }
    }

    /// What the filters can know of each row the list has with nothing folded: what a filter goes by, and what its values
    /// are counted from.
    static func facts(
        _ projects: [ProjectGroup], now: Date = .now, calendar: Calendar = .current
    ) -> [SessionListFacts] {
        projects.flatMap { project -> [SessionListFacts] in
            let chat = { (chat: ChatEntry, parents: [String]) in
                SessionListFacts(chat, project: project.project, in: parents, now: now, calendar: calendar)
            }
            let session = { (session: SessionEntry, parents: [String]) in
                SessionListFacts(session, project: project.project, in: parents, now: now, calendar: calendar)
            }
            func group(_ grouped: GroupedSessions, _ parents: [String]) -> [SessionListFacts] {
                let inside = parents + [grouped.parent.title, grouped.parent.reference].compactMap { $0 }
                return (grouped.chat.map { [chat($0, parents)] } ?? [])
                    + grouped.children.flatMap { child in
                        switch child {
                        case .session(let entry): [session(entry, inside)]
                        case .group(let nested): group(nested, inside)
                        }
                    }
            }
            let threads = project.chat == nil ? [] : project.threads.filter(\.showsUnderChat)
            return (project.chat.map { [chat($0, [])] } ?? []) + threads.map { session($0, []) }
                + project.drafts.map {
                    SessionListFacts($0, project: project.project, now: now, calendar: calendar)
                }
                + project.rows.flatMap { row in
                    switch row {
                    case .session(let entry): [session(entry, [])]
                    case .group(let grouped): group(grouped, [])
                    }
                }
        }
    }
}

extension SessionListContent.Project {
    /// All of `project`, its stopped sessions while it's unfolded.
    fileprivate init(_ project: ProjectGroup, unfolded: Bool, shipped: ShippedCards) {
        let folded = project.sessions.filter(\.folds)
        self.init(
            group: project, chatLines: project.chatLines(\.showsUnderChat), drafts: project.drafts,
            rows: project.rows.compactMap { $0.filtered({ !$0.folds || unfolded }) }.map {
                .init($0, shipped: shipped)
            },
            fold: folded.isEmpty
                ? nil : .init(count: folded.count, unread: folded.count(where: \.unread), unfolded: unfolded),
            filtered: nil)
    }

    /// What a filter leaves of `project`.
    fileprivate init(
        _ project: ProjectGroup, showing shown: @escaping (SessionListRow) -> Bool, count: SessionListContent.Count
    ) {
        let session = { (session: SessionEntry) in shown(.session(session.key)) }
        let chatLines = project.chatLines { $0.showsUnderChat && session($0) }
        self.init(
            group: project,
            // The chat alone only when it matches.
            chatLines: chatLines.count > 1 || chatLines.first?.row.map(shown) == true ? chatLines : [],
            drafts: project.drafts.filter { shown(.draft($0.key)) },
            rows: project.rows.compactMap { $0.filtered(session, keeping: { shown(.chat($0.chat)) }) }
                .map { .init($0, shipped: .whole) },
            fold: nil, filtered: count)
    }
}

extension GroupLine {
    /// What it opens; nothing for a parent's header or an expanded pile's row.
    public var row: SessionListRow? {
        switch item {
        case .projectChat(let chat), .chat(let chat, _): .chat(chat.chat)
        case .session(let session), .covered(let session, _): .session(session.key)
        case .header, .pile: nil
        }
    }

    /// The pile it's of: a covered session's, or the expanded one it's over.
    fileprivate var pile: ShippedPile? {
        switch item {
        case .covered(_, let pile), .pile(let pile): pile
        case .projectChat, .chat, .session, .header: nil
        }
    }
}

extension SessionListContent.Row {
    fileprivate init(_ row: ProjectRow, shipped: ShippedCards) {
        switch row {
        case .session(let session): self = .session(session)
        case .group(let group): self = .group(id: row.id, lines: group.lines(shipped: shipped))
        }
    }

    /// A group's lines; none for a session in no group.
    fileprivate var lines: [GroupLine] {
        switch self {
        case .session: []
        case .group(_, let lines): lines
        }
    }

    /// The rows it has that open something, top to bottom.
    fileprivate var listRows: [SessionListRow] {
        switch self {
        case .session(let session): [.session(session.key)]
        case .group(_, let lines): lines.compactMap(\.row)
        }
    }
}

extension ProjectRow {
    /// The row with only the sessions `shown` keeps; nil when nothing is left of it.
    fileprivate func filtered(
        _ shown: (SessionEntry) -> Bool, keeping: (ChatEntry) -> Bool = { _ in true }
    ) -> ProjectRow? {
        switch self {
        case .session(let session): shown(session) ? self : nil
        case .group(let group): group.filtered(shown, keeping: keeping).map(ProjectRow.group)
        }
    }
}

extension SessionEntry {
    public var isStopped: Bool {
        switch state {
        case .stopped: true
        case .creating, .live, .failed, .deleting, .deleteFailed, .clearFailed: false
        }
    }

    /// Whether it's behind its project's fold of stopped sessions: not while it's flagged, to come back to.
    var folds: Bool { isStopped && flag == nil }

    /// Whether a thread is listed under its project's chat: a stopped one only while it's unread or flagged, then it's in
    /// History.
    var showsUnderChat: Bool { !isStopped || unread || flag != nil }

    /// The title, else its prompt's first line, else "New session".
    public var displayTitle: String {
        if let title { return title }
        return draft?.text.firstLine ?? "New session"
    }
}

extension SessionFilterChoices {
    /// What can be chosen for `projects`, with `filter` as it is. `current`: the project of what's open, listed first.
    public init(
        _ projects: [ProjectGroup], filter: SessionFilter, labels: StatusLabels, flags: [SessionFlagKind],
        current: ProjectID?, now: Date = .now
    ) {
        self.init(
            SessionListContent.facts(projects, now: now), filter: filter, labels: labels, flags: flags,
            current: current)
    }
}
