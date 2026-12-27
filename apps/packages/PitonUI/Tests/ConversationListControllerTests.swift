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

    /// ↓ during the user's scroll (a flick slowing down) stops it and follows: the scroll's end, if it still comes from
    /// above the end, doesn't bring the button back.
    @Test func followingStopsTheUsersScroll() throws {
        let view = StackedList()
        let list = ConversationListController(style: style, view: view)
        view.size = CGSize(width: 400, height: 800)
        list.place(column: .unbounded, bottomInset: 120)
        list.show(session: session(), rows: try rows(), start: .end)
        list.userScrolled(.began)
        view.userMoved(by: -2000)
        list.userScrolled(.ended)
        // Another flick, still slowing down as ↓ is pressed.
        list.userScrolled(.began)
        view.userMoved(by: -300)
        #expect(list.position.offersBottom)
        let stops = view.stops
        list.handle(.follow)
        #expect(view.stops == stops + 1)
        #expect(list.position.mode == .following)
        #expect(!list.position.offersBottom)
        view.userMoved(by: -300)
        list.userScrolled(.ended)
        #expect(list.position.mode == .following)
        #expect(!list.position.offersBottom)
    }

    /// Rows that arrive and go are told to the list as such, so the rows that stay keep their views (and a selection in
    /// one); the end holds.
    @Test func rowsThatArriveLeaveTheOthersTheirViews() throws {
        let all = try rows()
        let view = StackedList()
        let list = shown(view, rows: Array(all.dropLast(3)) + [all[all.count - 1]])
        let drawn = view.draws.count
        list.update(rows: all)
        #expect(
            view.draws.dropFirst(drawn) == [
                .update(removed: [], inserted: [all.count - 3, all.count - 2], changed: [])
            ])
        #expect(list.rows == all)
        #expect(view.visible.maxY == view.contentHeight + 120)
        list.update(rows: Array(all[1...]))
        #expect(view.draws.last == .update(removed: [0], inserted: [], changed: []))
    }

    /// What changed between two lists of rows: contents, rows that arrived and went, or an order that says neither.
    @Test func rowChangesAreFoundByID() throws {
        let rows = Array(try rows().prefix(4))
        let connected = ConversationRow.tail(TailContent(connected: true))
        let away = ConversationRow.tail(TailContent(connected: false))
        #expect(RowChanges(from: rows, to: rows) == .content([]))
        #expect(RowChanges(from: rows + [connected], to: rows + [away]) == .content([4]))
        #expect(
            RowChanges(from: rows + [connected], to: Array(rows[1...]) + [away])
                == .rows(removed: [0], inserted: [], changed: [3]))
        #expect(
            RowChanges(from: Array(rows[0...2]), to: Array(rows[1...3]))
                == .rows(removed: [0], inserted: [2], changed: []))
        #expect(RowChanges(from: rows, to: rows.reversed()) == .everything)
    }

    /// A list at its end, whose steps glide (or jump, with Reduce Motion on).
    private func shown(_ view: StackedList, rows: [ConversationRow], reducesMotion: Bool = false)
        -> ConversationListController
    {
        let list = ConversationListController(style: style, view: view, reducesMotion: { reducesMotion })
        view.size = CGSize(width: 400, height: 800)
        list.place(column: .unbounded, bottomInset: 120)
        list.show(session: session(), rows: rows, start: .end)
        return list
    }

    /// Frames at 60 Hz, until the glide rests or `count` have run.
    private func frames(_ list: ConversationListController, _ count: Int = 600) {
        for _ in 0..<count {
            guard case .gliding = list.position.mode else { return }
            list.glider.frame(elapsed: 1 / 60)
        }
    }

    /// Presses during a glide add up, also in a view that rounds its offset to the display's pixels; at rest it reads.
    @Test(arguments: [nil, 0.5] as [CGFloat?]) func pressesAddUp(pixel: CGFloat?) throws {
        let view = StackedList()
        view.pixel = pixel
        let list = shown(view, rows: try rows())
        let start = view.visible.minY
        for _ in 0..<5 {
            list.handle(.move(.by(points: -100)))
            frames(list, 3)
        }
        #expect(view.visible.minY > start - 500, "still on its way")
        #expect(list.position.mode == .gliding(toEnd: false))
        frames(list)
        #expect(abs(view.visible.minY - (start - 500)) <= 0.5)
        guard case .reading = list.position.mode else {
            Issue.record("expected reading, got \(list.position.mode)")
            return
        }
    }

    /// Holding a key at an end queues nothing up: the opposite key moves at once.
    @Test func nothingQueuesUpPastTheEnd() throws {
        let view = StackedList()
        let list = shown(view, rows: try rows())
        let end = view.visible.minY
        for _ in 0..<10 { list.handle(.move(.by(points: 300))) }
        #expect(view.visible.minY == end)
        #expect(list.position.mode == .following)
        list.handle(.move(.by(points: -300)))
        #expect(list.glider.distanceLeft == -300)
    }

    /// The user's scroll, ↓, and a jump each end a glide: later frames move nothing.
    @Test func othersTakeOverAGlide() throws {
        let rows = try rows()
        let spot = try spot(rows)
        let takeovers: [(ConversationListController) -> Void] = [
            { $0.userScrolled(.began) },
            { $0.handle(.follow) },
            { $0.handle(.move(.reveal(spot.entry))) },
        ]
        for takeOver in takeovers {
            let view = StackedList()
            let list = shown(view, rows: rows)
            list.handle(.move(.by(points: -600)))
            frames(list, 5)
            takeOver(list)
            #expect(list.glider.distanceLeft == 0)
            let offset = view.visible.minY
            list.glider.frame(elapsed: 1 / 60)
            #expect(view.visible.minY == offset)
        }
    }

    /// A step that reaches the end lands there, though the end moved meanwhile, and follows.
    @Test func aStepToAGrowingEndFollows() throws {
        let rows = try rows()
        let view = StackedList()
        let list = shown(view, rows: Array(rows.dropLast(6)))
        list.handle(.move(.by(points: -400)))
        frames(list)
        list.handle(.move(.by(points: 400)))
        frames(list, 5)
        #expect(list.position.mode == .gliding(toEnd: true))
        let end = view.contentHeight
        list.update(rows: rows)
        #expect(view.contentHeight > end)
        frames(list)
        #expect(list.position.mode == .following)
        #expect(abs(view.contentHeight + 120 - 800 - view.visible.minY) < 1)
    }

    /// Older history landing above during a glide changes the offsets, not how far the content that shows moves.
    @Test func rowsLandingAboveKeepTheDistance() throws {
        let rows = try rows()
        // Where the last entry shows once a step up has rested, with older rows landing during it or not.
        func rest(landing: Bool) throws -> CGFloat {
            let view = StackedList()
            let list = shown(view, rows: Array(rows.dropFirst(20)))
            list.handle(.move(.by(points: -500)))
            frames(list, 5)
            if landing { list.update(rows: rows) }
            #expect(list.position.mode == .gliding(toEnd: false))
            frames(list)
            return view.contentHeight - view.visible.minY
        }
        #expect(abs(try rest(landing: true) - rest(landing: false)) < 1)
    }

    /// With Reduce Motion on, a step is a jump.
    @Test func reduceMotionJumps() throws {
        let view = StackedList()
        let list = shown(view, rows: try rows(), reducesMotion: true)
        let start = view.visible.minY
        list.handle(.move(.by(points: -500)))
        #expect(view.visible.minY == start - 500)
        guard case .reading = list.position.mode else {
            Issue.record("expected reading, got \(list.position.mode)")
            return
        }
    }

    /// Going to a match shows it a third down the visible height, deep in a tall message too, and reads there; marking
    /// alone moves nothing, nor does a match that shows already.
    @Test func aMatchScrollsIntoView() throws {
        let rows = try rows()
        let view = StackedList()
        let list = shown(view, rows: rows)
        // The message with the most text, by its last word.
        let messages = rows.compactMap { row -> AssistantDisplay? in
            if case .entry(.assistant(let message), _) = row { message } else { nil }
        }
        let message = try #require(messages.dropLast(2).max { $0.item.text.count < $1.item.text.count })
        let words = message.item.text.split { !$0.isLetter }.map(String.init)
        let word = try #require(words.last { $0.count > 3 })
        let count = TextMatcher.phrase(word).ranges(in: message.item.text).count
        func matches(_ index: Int, visits: Int) -> RowMatches {
            RowMatches(
                matcher: .phrase(word), items: [message.id],
                current: ConversationFind.Place(item: message.id, index: index), visits: visits)
        }
        let end = view.visible.minY
        list.mark(matches(0, visits: 0))
        let row = try #require(rows.firstIndex { $0.id == .entry(message.id) })
        #expect(list.drawing(row)?.marks?.current == 0)
        #expect(list.drawing(row == 0 ? 1 : 0)?.marks == nil, "no match, no marks")
        list.mark(matches(0, visits: 1))
        #expect(view.visible.minY < end)
        guard case .reading = list.position.mode else {
            Issue.record("expected reading, got \(list.position.mode)")
            return
        }
        let top = view.top(of: row)
        let bottom = top + list.rowHeight(row)
        list.mark(matches(count, visits: 2))
        // Its line is near the message's end: on screen, above the box.
        #expect(view.visible.maxY - 120 > bottom - 80, "\(view.visible) \(top)...\(bottom)")
        #expect(view.visible.minY < bottom)
        let place = view.visible.minY
        list.mark(matches(count, visits: 3))
        #expect(view.visible.minY == place, "it shows already")
        // One near the top is behind the find bar: it comes out from under it.
        list.mark(matches(0, visits: 4))
        let clear = view.visible.minY
        let third = (view.visible.height - 120) / 3
        let behind = (style.space.xl + FindBar.room(style.theme)) / 2
        let under = clear - view.top(of: row) + third - behind
        list.handle(.move(.place(ReadingSpot(entry: message.id, offset: under))))
        #expect(view.visible.minY > clear)
        list.mark(matches(0, visits: 5))
        #expect(abs(view.visible.minY - clear) < 1, "\(view.visible.minY), not \(clear)")
    }

    /// A keyboard move during the user's scroll stops it, and where it lands decides the mode.
    @Test func aMoveStopsTheUsersScroll() throws {
        let view = StackedList()
        let list = shown(view, rows: try rows())
        list.userScrolled(.began)
        let stops = view.stops
        list.handle(.move(.by(points: -500)))
        #expect(view.stops == stops + 1)
        frames(list)
        guard case .reading = list.position.mode else {
            Issue.record("expected reading, got \(list.position.mode)")
            return
        }
        list.handle(.move(.bottom))
        #expect(list.position.mode == .following)
    }
}

/// A list view that stacks rows at the controller's heights, with no views: what both platforms' lists do.
@MainActor
private final class StackedList: ConversationListView {
    weak var list: ConversationListController?
    var scrollView: PlatformView? { nil }
    /// The step it rounds its offset to, as a display's pixels; nil keeps it exact.
    var pixel: CGFloat?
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
    /// The rows it was asked to draw, in order.
    private(set) var draws: [Draw] = []

    enum Draw: Equatable {
        case all
        case rows(IndexSet)
        case update(removed: IndexSet, inserted: IndexSet, changed: IndexSet)
    }

    func reload() { draws.append(.all) }
    func reload(_ rows: IndexSet) { draws.append(.rows(rows)) }

    func update(removed: IndexSet, inserted: IndexSet, changed: IndexSet, take: () -> Void) {
        draws.append(.update(removed: removed, inserted: inserted, changed: changed))
        take()
    }
    func settle() {}
    func scroll(to y: CGFloat) { offset = pixel.map { (y / $0).rounded() * $0 } ?? y }
    func inset(bottom: CGFloat) { self.bottom = bottom }

    /// How many times the list stopped the user's scroll.
    private(set) var stops = 0
    func stopUserScroll() { stops += 1 }

    /// The user's scroll (or its momentum) moved the list by `points`, up when negative.
    func userMoved(by points: CGFloat) {
        offset = max(offset + points, 0)
        list?.scrolled()
    }
}
