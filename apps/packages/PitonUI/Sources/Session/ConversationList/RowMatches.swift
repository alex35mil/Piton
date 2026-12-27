import Foundation
import PitonKit

/// What the conversation list marks: the messages a search found something in, and the match it goes to.
struct RowMatches: Equatable {
    let matcher: TextMatcher
    /// The messages that have matches: no other's text is marked.
    let items: Set<ItemID>
    let current: ConversationFind.Place?
    /// Grows each time the list is to go to the current match; marking alone moves nothing.
    let visits: Int

    /// What `row` marks; nil for a row without a match.
    @MainActor
    func marks(in row: ConversationRow, style: RowStyle) -> MatchMarks? {
        guard let item = Self.message(of: row), items.contains(item) else { return nil }
        return MatchMarks(
            matcher: matcher, current: current.flatMap { $0.item == item ? $0.index : nil },
            color: style.color(.warning))
    }

    /// The message `row` shows, when it's one that's searched.
    private static func message(of row: ConversationRow) -> ItemID? {
        switch row {
        case .entry(.user(let user), _): user.id
        case .entry(.assistant(let message), _): message.id
        case .entry(.tools, _), .entry(.summary, _), .entry(.notice, _), .entry(.run, _), .entry(.other, _),
            .entry(.rotation, _), .entry(.carryOver, _), .entry(.agentMessage, _), .tail, .end:
            nil
        }
    }
}
