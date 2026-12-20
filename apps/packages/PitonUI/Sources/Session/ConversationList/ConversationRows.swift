import Foundation
import PitonKit

/// Which row of the conversation list: an entry by its id, or one of what follows the entries. Stable across changes,
/// so a row's height and its view stay with it.
enum RowID: Hashable {
    case entry(ItemID)
    /// What follows the entries: the user's pending and queued messages, other agents' waiting messages, the active run
    /// or compaction.
    case tail
    /// The room below the last row (`space.l` from the last card's bottom, as the prompt box's band).
    case end
}

/// One row of the conversation list.
enum ConversationRow: Equatable {
    /// An entry; `turnCopy` when its run line leads with Copy Response.
    case entry(ConversationEntry, turnCopy: TurnCopy?)
    /// What follows the entries, while there's any (`RowID.tail`).
    case tail(TailContent)
    case end

    var id: RowID {
        switch self {
        case .entry(let entry, _): .entry(entry.id)
        case .tail: .tail
        case .end: .end
        }
    }
}

/// What follows a session's entries: the user's messages not in the conversation yet, its queue, other agents' messages
/// waiting for the agent, and what pi is doing now.
struct TailContent: Equatable {
    var pending: [PendingMessage] = []
    /// Whether the link is up as the rows are made: a pending message's label says Not sent while it's down
    /// (`PendingStatus.of`), so a change of the link is a change of the tail.
    var connected = true
    var queue: [QueuedMessage] = []
    /// Each queued message's text as Markdown (`SessionModel.queuedMarkdown`).
    var queueMarkdown: [QueuedMessageID: MarkdownDocument] = [:]
    var waiting: [WaitingMessage] = []
    var run: ActiveRun?
    var compaction: ActiveCompaction?

    var isEmpty: Bool {
        pending.isEmpty && queue.isEmpty && waiting.isEmpty && run == nil && compaction == nil
    }
}

extension ConversationRow {
    /// A session's rows: its entries, what follows them when there's any, and the end's room.
    static func rows(entries: [ConversationEntry], turnCopies: [ItemID: TurnCopy], tail: TailContent)
        -> [ConversationRow]
    {
        var rows = entries.map { ConversationRow.entry($0, turnCopy: turnCopies[$0.id]) }
        if !tail.isEmpty { rows.append(.tail(tail)) }
        rows.append(.end)
        return rows
    }
}

/// What the list keeps for one session while the store keeps its model: its rows' state (what's open, fetched outputs)
/// and their heights by width in one style. Where it was left is the session's reading spot (`Store.readingSpots`). One
/// view of a session (a run): a new view's item ids start again, so it starts anew.
@MainActor
final class SessionRows {
    let session: SessionKey
    let view: ViewID?
    /// The rows' own state: kept with their heights, since an open fold is part of its row's height.
    let context: RowContext
    /// Each row's height at a width, and the row it was measured for: a row that changed is measured again.
    private var heights: [RowID: (row: ConversationRow, width: CGFloat, height: CGFloat)] = [:]
    /// The style the heights were measured in.
    private var style: RowStyle?

    init(session: SessionKey, view: ViewID?, context: RowContext) {
        self.session = session
        self.view = view
        self.context = context
    }

    /// The style the rows draw in now: heights measured in another (the theme or its fonts changed while the session
    /// was away, or now) are forgotten.
    func use(_ style: RowStyle) {
        guard style !== self.style else { return }
        self.style = style
        heights = [:]
    }

    /// `row`'s height at `width`, when it was measured for this row at this width.
    func height(of row: ConversationRow, width: CGFloat) -> CGFloat? {
        guard let kept = heights[row.id], kept.width == width, kept.row == row else { return nil }
        return kept.height
    }

    func keep(_ height: CGFloat, of row: ConversationRow, width: CGFloat) {
        heights[row.id] = (row, width, height)
    }

    /// The mean height of the rows measured at `width`: what a row not measured yet is taken to be until it is.
    func estimate(width: CGFloat) -> CGFloat {
        var total: CGFloat = 0
        var count = 0
        for kept in heights.values where kept.width == width {
            total += kept.height
            count += 1
        }
        // Whole points, as measured heights are: row tops stay whole, so a place restores to the point.
        return count > 0 ? (total / CGFloat(count)).rounded() : 120
    }

    /// Forgets one row's height: what it draws changed without the row changing (a diagram switched to its source).
    func forgetHeight(of id: RowID) {
        heights[id] = nil
    }
}

/// Each shown session's `SessionRows`, so a session switched back to shows its rows at the heights and state they had,
/// instead of measuring them anew. One per window (`RootView` owns it, in the environment, as `ImageLibraries`); a
/// session's rows live as long as the store keeps its model (`Store.shown`).
@MainActor
@Observable
final class ConversationRowCache {
    @ObservationIgnored private var sessions: [SessionKey: SessionRows] = [:]

    init() {}

    /// `session`'s rows for `view`: the kept ones, or new ones in a new `context` when there are none or they're of
    /// another view.
    func rows(for session: SessionKey, view: ViewID?, context: () -> RowContext) -> SessionRows {
        if let kept = sessions[session], kept.view == view || view == nil { return kept }
        let rows = SessionRows(session: session, view: view, context: context())
        sessions[session] = rows
        return rows
    }

    /// Lets go of the rows of sessions the store no longer keeps.
    func prune(keeping shown: Set<SessionKey>) {
        sessions = sessions.filter { shown.contains($0.key) }
    }
}
