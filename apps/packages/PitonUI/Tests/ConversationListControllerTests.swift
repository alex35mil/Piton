import Foundation
import PitonBenchFixture
import PitonKit
import Testing

@testable import PitonKit
@testable import PitonUI

/// The list's place over a list view that stacks rows at the controller's heights, as both platforms' lists do: a
/// return holds the reading spot, the prompt box growing keeps the content at its bottom edge, and the box's first
/// height isn't growth.
@MainActor
struct ConversationListControllerTests {
    private let store = Store(
        endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)

    private var style: RowStyle {
        let theme = Theme(Theme.builtIn, appearance: .dark)
        return RowStyle(theme: theme, typography: theme.typography)
    }

    private func rows() throws -> [ConversationRow] {
        let conversation = LongConversation(count: 60)
        let data = try JSONEncoder().encode(conversation.snapshot(seq: 0, status: .idle))
        var model = SessionModel(session: LongConversation.session)
        try model.apply(try JSONDecoder().decode(Snapshot.self, from: data))
        return ConversationRow.rows(entries: model.entries, turnCopies: [:], tail: TailContent())
    }

    private func session() -> SessionRows {
        SessionRows(
            session: LongConversation.session, view: nil,
            context: RowContext(store: store, session: LongConversation.session, images: ImageLibrary(store: store)))
    }

    /// A reading spot well above the end.
    private func spot(_ rows: [ConversationRow]) throws -> ReadingSpot {
        guard case .entry(let entry, _) = rows[rows.count / 2] else { throw Unexpected.notAnEntry }
        return ReadingSpot(entry: entry.id, offset: 40)
    }

    private enum Unexpected: Error {
        case notAnEntry
    }

    /// A return shows the list before it has a frame or a measured box (iOS's split view pushes it; SwiftUI measures
    /// the box after): the spot holds through the frame and the box's first height.
    @Test func aReturnHoldsItsSpotThroughTheBoxsFirstHeight() throws {
        let rows = try rows()
        let spot = try spot(rows)
        let view = StackedList()
        let list = ConversationListController(style: style, view: view)
        list.place(column: .unbounded, bottomInset: nil)
        list.show(session: session(), rows: rows, start: .place(spot))
        view.size = CGSize(width: 400, height: 800)
        list.frameChanged()
        list.place(column: .unbounded, bottomInset: 120)
        #expect(list.place() == spot)
    }

    /// While reading, the box growing keeps what was just above it there: the spot moves down by as much.
    @Test func theBoxGrowingKeepsTheContentAboveIt() throws {
        let rows = try rows()
        let spot = try spot(rows)
        let view = StackedList()
        let list = ConversationListController(style: style, view: view)
        view.size = CGSize(width: 400, height: 800)
        list.place(column: .unbounded, bottomInset: 120)
        list.show(session: session(), rows: rows, start: .place(spot))
        #expect(list.place() == spot)
        let top = view.visible.minY
        list.place(column: .unbounded, bottomInset: 180)
        #expect(view.visible.minY == top + 60)
    }
}

/// A list view that stacks rows at the controller's heights, with no views: what both platforms' lists do.
@MainActor
private final class StackedList: ConversationListView {
    weak var list: ConversationListController?
    var size = CGSize.zero
    private var offset: CGFloat = 0
    private var bottom: CGFloat = 0

    private var tops: [CGFloat] {
        var tops: [CGFloat] = [0]
        for row in 0..<(list?.rows.count ?? 0) { tops.append(tops[row] + (list?.rowHeight(row) ?? 0)) }
        return tops
    }

    var visible: CGRect { CGRect(origin: CGPoint(x: 0, y: offset), size: size) }
    var contentHeight: CGFloat { tops.last ?? 0 }
    func top(of row: Int) -> CGFloat { tops[min(max(row, 0), tops.count - 1)] }

    func row(at y: CGFloat) -> Int? {
        let tops = tops
        guard y >= 0, y < tops[tops.count - 1] else { return nil }
        return tops.lastIndex { $0 <= y }
    }

    func rows(in rect: CGRect) -> Range<Int> {
        let count = tops.count - 1
        guard count > 0 else { return 0..<0 }
        let first = row(at: max(rect.minY, 0)) ?? 0
        let last = row(at: min(rect.maxY, contentHeight - 0.5)) ?? (count - 1)
        return first <= last ? first..<(last + 1) : 0..<0
    }

    func isDrawn(_ row: Int) -> Bool { rows(in: visible).contains(row) }
    func heightsChanged(_ rows: IndexSet) {}
    func reload() {}
    func reload(_ rows: IndexSet) {}
    func settle() {}
    func scroll(to y: CGFloat) { offset = y }
    func inset(bottom: CGFloat) { self.bottom = bottom }
}
