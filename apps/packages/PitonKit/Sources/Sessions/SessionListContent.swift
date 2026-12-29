import Foundation

/// A row of the session list that opens something.
public enum SessionListRow: Sendable, Hashable {
    case session(SessionKey)
    case chat(ChatID)
    /// A session not created yet, by its draft's key.
    case draft(String)
}

/// What the session list shows, top to bottom: its projects, and each one's rows. The one place that decides it: the
/// list draws this, and the keys move through its `order`.
public struct SessionListContent: Sendable, Hashable {
    public struct Project: Sendable, Hashable, Identifiable {
        public let group: ProjectGroup
        /// The project's chat, its threads under it: a stopped one only while it's unread or flagged, then it's in History.
        public let chatLines: [GroupLine]
        public let drafts: [Draft]
        /// Its groups and the sessions in none.
        public let rows: [ProjectRow]
        /// The fold for its stopped sessions; nil without any.
        public let fold: Fold?

        public var id: String { group.id }

        /// The rows that open something, top to bottom.
        var order: [SessionListRow] {
            chatLines.compactMap(\.row) + drafts.map { .draft($0.key) } + rows.flatMap(\.listRows)
        }
    }

    /// A project's stopped sessions, behind one row: not the flagged ones, which the user means to come back to.
    public struct Fold: Sendable, Hashable {
        public let count: Int
        /// How many of them are unread.
        public let unread: Int
        public let unfolded: Bool
    }

    public let projects: [Project]

    /// `unfolded`: the projects whose stopped sessions show.
    public init(_ projects: [ProjectGroup], unfolded: Set<String>) {
        self.projects = projects.map { project in
            let unfolded = unfolded.contains(project.path)
            let shown = { (session: SessionEntry) in !session.folds || unfolded }
            let folded = project.sessions.filter(\.folds)
            return Project(
                group: project, chatLines: project.chatLines(\.showsUnderChat), drafts: project.drafts,
                rows: project.rows.compactMap { $0.filtered(shown) },
                fold: folded.isEmpty
                    ? nil : Fold(count: folded.count, unread: folded.count(where: \.unread), unfolded: unfolded))
        }
    }

    /// The rows that open something, top to bottom.
    public var order: [SessionListRow] { projects.flatMap(\.order) }

    /// The id of `row` in the list, which it scrolls to; nil when it isn't there.
    public func id(of row: SessionListRow) -> String? {
        switch row {
        case .session(let key): ProjectRow.id(ofSession: key)
        case .draft(let key): key
        case .chat:
            projects.lazy.flatMap { $0.chatLines + $0.rows.flatMap(\.lines) }.first { $0.row == row }?.id
        }
    }
}

extension GroupLine {
    /// What it opens; nothing for a parent's header.
    public var row: SessionListRow? {
        switch item {
        case .projectChat(let chat), .chat(let chat, _): .chat(chat.chat)
        case .session(let session): .session(session.key)
        case .header: nil
        }
    }
}

extension ProjectRow {
    /// A group's lines; none for a session in no group.
    fileprivate var lines: [GroupLine] {
        switch self {
        case .session: []
        case .group(let group): group.lines
        }
    }

    /// The rows it has that open something, top to bottom.
    fileprivate var listRows: [SessionListRow] {
        switch self {
        case .session(let session): [.session(session.key)]
        case .group: lines.compactMap(\.row)
        }
    }

    /// The row with only the sessions `shown` keeps; nil when nothing is left of it.
    fileprivate func filtered(_ shown: (SessionEntry) -> Bool) -> ProjectRow? {
        switch self {
        case .session(let session): shown(session) ? self : nil
        case .group(let group): group.filtered(shown).map(ProjectRow.group)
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
