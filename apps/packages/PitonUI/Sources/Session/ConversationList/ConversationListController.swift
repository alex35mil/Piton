import Foundation
import PitonKit

/// The conversation list on either platform: its rows, their heights, and where it is. Each row's height comes from its
/// layout (`RowLayouts`), computed without a view and kept per session and width (`SessionRows`), so its end is real: it
/// opens at the end by measuring from the last row up before it shows, and keeps its place as an entry and an offset
/// into it. Rows that change height above the place move the offset by as much in the same pass, so what shows doesn't
/// move. Who moves it is `ConversationPosition`'s.
///
/// The platform's list (`ConversationListView`: the Mac's table, iOS's collection view) draws the rows and reports
/// its geometry and the user's scrolls; everything it decides is here.
@MainActor
final class ConversationListController: GlidingScroll {
    let view: any ConversationListView
    private(set) var rows: [ConversationRow] = []
    private var index: [RowID: Int] = [:]
    private var session: SessionRows?
    private(set) var position = ConversationPosition.starting(.end).0
    private(set) var style: RowStyle
    /// The session's rows' layouts: its context's (what's expanded, a fetched output) and the style's.
    private var layouts: RowLayouts?
    /// The column: where the rows' content starts across the list, and how wide it is.
    private var column = ConversationColumn.unbounded
    /// The matches its rows mark.
    private var matches: RowMatches?
    /// The room the prompt box covers at the bottom, once it's measured: a new view's box is measured after the list may
    /// have its frame (iOS's return), and its first height isn't the box growing.
    private var boxRoom: CGFloat?
    private var bottomInset: CGFloat { boxRoom ?? 0 }
    /// The list moving itself: its own scrolls aren't the user's.
    private var moving = false
    /// Moves the list for the keyboard's steps, while the position is `gliding`.
    private(set) lazy var glider = ScrollGlider(self, reducesMotion: reducesMotion)
    private let reducesMotion: @MainActor () -> Bool
    /// Whether the list has a real frame to place its rows in. A return rebuilds the conversation's view, so the list
    /// is shown before it has one: until then it holds what it was asked to reach, and reads no place from its view
    /// (its offsets are among rows laid out in no space).
    private var framing = Framing.waiting(.end)
    /// The width the rows were last measured at: the list is made before it has a frame (a return rebuilds the
    /// conversation's view), so its first real frame changes it.
    private var measuredWidth: CGFloat = 0

    private enum Framing {
        /// No frame yet: once it comes, the list goes to what it holds.
        case waiting(Kept)
        case framed
    }

    /// What the list reports back to its owner: the position's mode changed (the ↓ button, the reading spot), the
    /// list asks for older history, or how far it's scrolled from its top (the heading's fade).
    var changed: (@MainActor (ConversationPosition) -> Void)?
    var loadEarlier: (@MainActor () -> Void)?
    var scrolledFromTop: (@MainActor (CGFloat) -> Void)?

    init(
        style: RowStyle, view: any ConversationListView,
        reducesMotion: @escaping @MainActor () -> Bool = ScrollGlider.systemReducesMotion
    ) {
        self.style = style
        self.reducesMotion = reducesMotion
        self.view = view
        view.list = self
    }

    // MARK: Showing a session

    /// Shows `session`'s `rows`, starting as `start` says (its kept place, a saved spot, or its end).
    func show(session: SessionRows, rows: [ConversationRow], start: ConversationPosition.Start) {
        glider.stop()
        self.session = session
        session.use(style)
        layouts = RowLayouts(context: session.context, style: style)
        session.context.changed = { [weak self] id in self?.remeasure(id) }
        session.context.refolding = { [weak self] message, anchor, change in
            guard let self else { return change() }
            refold(message, keeping: anchor, change)
        }
        self.rows = rows
        reindex()
        let (position, action) = ConversationPosition.starting(start)
        self.position = position
        guard hasFrame else {
            // Placed once its frame comes (`frameChanged`).
            framing = .waiting(Self.target(action) ?? .end)
            reload()
            changed?(position)
            return
        }
        framing = .framed
        measuredWidth = width
        visibleHeightChanged()
        measureAround(action)
        reload()
        perform(action)
        changed?(position)
    }

    /// The rows tell the visible height (an expanded tool run takes part of it) wherever it can change, before they're
    /// measured: the rows it sized lose their heights, and the list is told of the ones it has.
    private func visibleHeightChanged() {
        guard let session, case .framed = framing else { return }
        let sized = session.context.visibleHeightChanged(to: visibleHeight)
        guard !sized.isEmpty else { return }
        for id in sized { session.forgetHeight(of: id) }
        let rows = IndexSet(sized.compactMap { index[$0] })
        for row in rows where isVisible(row) { _ = height(row) }
        if !rows.isEmpty { noteHeights(rows) }
    }

    /// Whether the list has room to lay its rows out in.
    private var hasFrame: Bool { view.visible.width > 0 && view.visible.height > 0 }

    /// What a starting action asks the list to reach.
    private static func target(_ action: ConversationPosition.Action) -> Kept? {
        switch action {
        case .toEnd: .end
        case .toPlace(let place): .place(place)
        case .by, .loadEarlier: nil
        }
    }

    /// The rows changed (the model, the pending and queued messages): rows that changed or arrived are measured
    /// again, and the list keeps its end or its place.
    func update(rows new: [ConversationRow]) {
        guard new != rows else { return }
        let kept = keeping()
        switch (RowChanges(from: rows, to: new), framing) {
        case (.content(let changed), _):
            take(new)
            let visible = IndexSet(changed.filter(isVisible))
            for row in visible { _ = height(row) }
            noteHeights(changed)
            // The rows on screen draw their new content; the others draw it when they come into view.
            let drawn = IndexSet(visible.filter(view.isDrawn))
            if !drawn.isEmpty { reload(drawn) }
        case (.rows(let removed, let inserted, let changed), .framed):
            own {
                view.update(removed: removed, inserted: inserted, changed: changed) {
                    take(new)
                    measureKept(kept)
                }
            }
        case (.rows, .waiting), (.everything, _):
            take(new)
            measureKept(kept)
            reload()
        }
        restore(kept)
    }

    private func take(_ new: [ConversationRow]) {
        rows = new
        reindex()
        layouts?.prune(keeping: Set(index.keys))
    }

    /// The rows around what the list keeps, measured before they show.
    private func measureKept(_ kept: Kept?) {
        measureTail()
        if case .place(let place)? = kept, let row = index[.entry(place.entry)] { measure(around: row) }
    }

    /// The theme or its fonts changed: every row is measured again at the new style, keeping the place.
    func restyle(_ style: RowStyle) {
        guard style !== self.style else { return }
        let kept = keeping()
        self.style = style
        layouts?.restyle(style)
        session?.use(style)
        measureTail()
        reload()
        restore(kept)
    }

    /// One row's content changed without its row changing (a block expanded, a diagram switched to its source, a
    /// full output came): it's measured and drawn again, the place kept.
    func remeasure(_ id: RowID) {
        guard let row = index[id] else { return }
        session?.forgetHeight(of: id)
        let kept = keeping()
        _ = height(row)
        noteHeights([row])
        reload([row])
        restore(kept)
    }

    // MARK: Folding

    /// Opens or folds one of the user's messages (`change`), and keeps what `anchor` says where it is. Opening one at the
    /// conversation's end stops following it: what the user opened stays, instead of its end taking its place.
    private func refold(_ message: String, keeping anchor: FoldAnchor, _ change: @MainActor () -> Void) {
        guard case .framed = framing, let before = shownFold(where: { $0.message == message }) else {
            // Not on screen: what shows stays where it is.
            let kept = keeping()
            change()
            measureAgain(message)
            restore(kept)
            return
        }
        glider.stop()
        own { view.stopUserScroll() }
        let top = view.visible.minY
        let place = place()
        let endShows = before.frame.maxY <= top + visibleHeight
        change()
        measureAgain(message)
        measureNeighbors(of: before.row)
        own { view.settle() }
        guard let after = placedFolds(in: before.row).last(where: { $0.fold.id == before.fold.id })?.frame else {
            return land()
        }
        // A message whose top is above the screen's, with its end past it, folds to its top.
        let toTop = after.minY - style.space.xl
        let withPlace = place.flatMap { place in
            index[.entry(place.entry)].map { view.top(of: $0) + place.offset }
        }
        switch anchor {
        case .above: scrollTo(withPlace ?? top)
        case .below: scrollTo(after.maxY - (before.frame.maxY - top))
        case .nearest:
            if endShows {
                scrollTo(after.maxY - (before.frame.maxY - top))
            } else if before.frame.minY >= top {
                scrollTo(withPlace ?? top)
            } else {
                scrollTo(toTop)
            }
        }
        land()
    }

    /// The key's: opens the lowest message on screen that has something folded, its code included, or folds all of it when
    /// nothing is. Nothing without such a message.
    func toggleMessage() {
        guard case .framed = framing, let shown = shownFold(where: { _ in true })?.fold else { return }
        if shown.hidesSome {
            session?.context.refold(shown.message, keeping: .above) { $0.openAll(codes: shown.codes.map(\.code)) }
        } else {
            session?.context.refold(shown.message, keeping: .nearest) { $0.foldAll() }
        }
    }

    /// The lowest message on screen, above the prompt box, that folds and `matches`: its row, and its frame in the content.
    private func shownFold(where matches: (PlacedFold) -> Bool) -> (row: Int, fold: PlacedFold, frame: CGRect)? {
        let top = view.visible.minY
        for row in visibleRows(margin: 0).reversed() where rows.indices.contains(row) {
            let shown = placedFolds(in: row).last {
                matches($0.fold) && $0.frame.maxY > top && $0.frame.minY < top + visibleHeight
            }
            if let shown { return (row, shown.fold, shown.frame) }
        }
        return nil
    }

    /// `row`'s messages that fold, with their frames in the content.
    private func placedFolds(in row: Int) -> [(fold: PlacedFold, frame: CGRect)] {
        guard let layouts, !rows[row].messages.isEmpty else { return [] }
        let top = view.top(of: row)
        return layouts.layout(rows[row], width: width).folds.map { ($0, $0.frame.offsetBy(dx: 0, dy: top)) }
    }

    /// Measures and draws again every row that shows `message`.
    private func measureAgain(_ message: String) {
        let changed = IndexSet(rows.indices.filter { rows[$0].messages.contains(message) })
        guard !changed.isEmpty else { return }
        for row in changed { session?.forgetHeight(of: rows[row].id) }
        if case .framed = framing { for row in changed { _ = height(row) } }
        noteHeights(changed)
        reload(changed)
    }

    /// The rows a screen each way from `row`, measured before they come into view.
    private func measureNeighbors(of row: Int) {
        var missing = IndexSet()
        for rows in [Array(rows.indices[..<row].reversed()), Array(rows.indices[(row + 1)...])] {
            var room = view.visible.height
            for row in rows where room > 0 {
                if session?.height(of: self.rows[row], width: width) == nil { missing.insert(row) }
                room -= height(row)
            }
        }
        if !missing.isEmpty { noteHeights(missing) }
    }

    /// Marks `new` in the rows, and goes to its current match when it's asked for again (`visits`).
    func mark(_ new: RowMatches?) {
        guard new != matches else { return }
        let old = matches
        matches = new
        let drawn = IndexSet(visibleRows(margin: view.visible.height).filter(view.isDrawn))
        if !drawn.isEmpty { reload(drawn) }
        if let new, new.visits != old?.visits { showCurrent(new) }
    }

    /// Scrolls to the current match: a third down the visible height, unless it shows already.
    private func showCurrent(_ matches: RowMatches) {
        guard let place = matches.current, let row = index[.entry(place.item)] else { return }
        var offset: CGFloat = 0
        if case .framed = framing {
            if let hiding = layouts?.hiding(place.index, matches.matcher, in: rows[row], width: width) {
                session?.context.refold(hiding.message, keeping: .above) { $0.open(code: hiding.code) }
            }
            let kept = keeping()
            measure(around: row)
            noteHeights([row])
            restore(kept)
            offset = layouts?.top(of: place.index, matches.matcher, in: rows[row], width: width) ?? 0
            let shown = view.top(of: row) + offset - view.visible.minY
            guard shown < style.space.xl || shown > visibleHeight - style.space.xl * 2 else { return }
        }
        handle(.move(.place(ReadingSpot(entry: place.item, offset: offset - visibleHeight / 3))))
    }

    /// The column moved or changed width, or the prompt box's room changed (nil: not measured yet).
    func place(column: ConversationColumn, bottomInset room: CGFloat?) {
        let widthChanged = column.width != self.column.width || column.leading != self.column.leading
        let insetChanged = room != boxRoom
        guard widthChanged || insetChanged else { return }
        // The box grew or shrank: only between two measured heights. Its first height is where it was all along.
        let growth: CGFloat =
            switch (boxRoom, room) {
            case (let old?, let new?): new - old
            case (nil, _), (_, nil): 0
            }
        // Before its frame, what it holds stays as it is: the box's room changes no place yet.
        let kept: Kept? =
            switch framing {
            case .waiting(let target): target
            case .framed: keepingForInset(growth)
            }
        self.column = column
        boxRoom = room
        own { view.inset(bottom: bottomInset) }
        if insetChanged { visibleHeightChanged() }
        if widthChanged { remeasureForWidth(kept) }
        restore(kept)
    }

    // MARK: Events

    /// The ↓ button, a sent message, a keyboard move, or news of older history.
    func handle(_ event: ConversationPosition.Event) {
        let before = position
        let action = position.handle(event)
        log(event, from: before, action: action)
        // Whatever took the list over from a glide ends it.
        switch position.mode {
        case .gliding: break
        case .following, .scrolling, .reading, .opening: glider.stop()
        }
        if let action { perform(action) }
        if position != before { changed?(position) }
        switch event {
        case .hasEarlier, .loadedEarlier: askIfNearTop()
        case .follow, .userScrolling, .userIdle, .gliding, .landed, .move, .nearTop, .located: break
        }
    }

    /// One event and what it did, as the list found it (the `scroll` category, at debug), so a list that ends in the
    /// wrong mode can be traced. Being near the top, reported on each scroll there, is logged only when it does
    /// something.
    private func log(
        _ event: ConversationPosition.Event, from before: ConversationPosition, action: ConversationPosition.Action?
    ) {
        switch event {
        case .nearTop where action == nil && position == before: return
        case .follow, .userScrolling, .userIdle, .gliding, .landed, .move, .nearTop, .hasEarlier, .loadedEarlier,
            .located:
            break
        }
        let session = session.map { "\($0.session)" } ?? "none"
        let action = action.map { "\($0)" } ?? "none"
        AppLogging.shared.record(
            "conversation session=\(session) \(event.name) \(before.mode) -> \(position.mode) action=\(action) "
                + "offset=\(Int(view.visible.minY)) end=\(Int(furthest))",
            category: "scroll")
    }

    /// Older history is asked for when the visible top is within a screen of the content's top. A scroll there asks;
    /// so does learning there is older history, or a page landing, while the top already is there: a conversation
    /// shorter than its frame (a new session's) never scrolls, and asked for nothing.
    private func askIfNearTop() {
        let visible = view.visible
        guard case .framed = framing, visible.minY < visible.height else { return }
        handle(.nearTop)
    }

    private func perform(_ action: ConversationPosition.Action) {
        // Unframed: an action that names where to be becomes what the list holds; loading still goes ahead.
        if case .waiting = framing {
            switch action {
            case .toEnd, .toPlace, .by:
                if let target = Self.target(action) { framing = .waiting(target) }
                return
            case .loadEarlier:
                break
            }
        }
        // A move for the user (↓, a send, the keyboard's) ends their scroll in progress, so it doesn't carry the list
        // on from where the move lands. The list's own corrections never do: they keep the user's scroll going.
        switch action {
        case .toEnd, .toPlace, .by: own { view.stopUserScroll() }
        case .loadEarlier: break
        }
        switch action {
        case .toEnd:
            measureTail()
            scrollTo(furthest)
        case .toPlace(let place):
            guard let row = index[.entry(place.entry)] else {
                scrollTo(furthest)
                return
            }
            measure(around: row)
            own { view.settle() }
            scrollTo(view.top(of: row) + place.offset)
            land()
        case .by(let points):
            let visible = view.visible
            let target = visible.minY + glider.distanceLeft + points
            // The rows the move brings into view, measured before it goes there; what shows stays where it is.
            let kept = keeping()
            measure(from: max(target - visible.height, 0), to: target + visible.height * 2)
            restore(kept)
            switch glider.move(by: points) {
            case .landed: land()
            case .gliding(let toEnd): handle(.gliding(toEnd: toEnd))
            }
        case .loadEarlier:
            loadEarlier?()
        }
    }

    /// A move the list made came to rest: where it landed decides the mode.
    private func land() {
        handle(.landed(atEnd: atEnd, place: place()))
    }

    // MARK: GlidingScroll

    var glideOffset: CGFloat { view.visible.minY }
    var glideRange: ClosedRange<CGFloat> { 0...furthest }
    var glideView: PlatformView? { view.scrollView }
    func glide(to offset: CGFloat) { scrollTo(offset) }
    func glideRested() { land() }

    // MARK: What the platform's list reports

    /// The user started scrolling (a wheel, a trackpad, a drag, a scroll bar), or their scroll came to rest.
    func userScrolled(_ phase: UserScroll) {
        switch phase {
        case .began:
            handle(.userScrolling)
        case .ended:
            handle(.userIdle(atEnd: atEnd, place: place()))
        }
    }

    enum UserScroll {
        case began, ended
    }

    /// The list scrolled, by the user or by itself.
    func scrolled() {
        let visible = view.visible
        scrolledFromTop?(visible.minY)
        // Near the top, by the user's scroll or a move the list made for the keyboard: older history is asked for.
        if visible.minY < visible.height { handle(.nearTop) }
        guard !moving else { return }
        switch framing {
        case .waiting: return
        case .framed: break
        }
        // Rows coming into view (and a screen past) get their heights, the place kept.
        let missing = IndexSet(
            visibleRows(margin: visible.height).filter { session?.height(of: rows[$0], width: width) == nil })
        if !missing.isEmpty {
            let kept = keeping()
            for row in missing { _ = height(row) }
            noteHeights(missing)
            restore(kept)
        }
    }

    /// The list's frame changed: its first real frame, the window resizing, the on-screen keyboard.
    func frameChanged() {
        switch framing {
        case .waiting(let target):
            // The first frame: the rows around what the list holds are measured, and it goes there.
            guard hasFrame else { return }
            framing = .framed
            visibleHeightChanged()
            remeasureForWidth(target)
            restore(target)
            // A match gone to before the frame: only now can what folds it be opened, and its line found.
            if let matches, matches.visits > 0 { showCurrent(matches) }
            askIfNearTop()
        case .framed:
            // A new width measures the rows around the end or the place again before anything shows; a new height
            // measures the rows it sizes, and keeps the end or the place.
            let kept = keeping()
            visibleHeightChanged()
            if width != measuredWidth { remeasureForWidth(kept) }
            restore(kept)
        }
    }

    /// The rows around what the list keeps, measured at the current width, and the list told their heights.
    private func remeasureForWidth(_ kept: Kept?) {
        guard view.visible.width > 0 else { return }
        measuredWidth = width
        measureKept(kept)
        reload()
    }

    // MARK: Rows for the platform's list

    /// `row`'s height in the list, the room after it included: the kept one, else the session's estimate until it's
    /// measured.
    func rowHeight(_ row: Int) -> CGFloat {
        let item = rows[row]
        let spacing: CGFloat =
            switch item {
            case .end: 0
            case .entry, .tail: style.spacing
            }
        let height = session?.height(of: item, width: width) ?? session?.estimate(width: width) ?? 120
        return max(height + spacing, 1)
    }

    /// What `row` draws: its placed parts at the list's width. A row first drawn at an estimate keeps its measured
    /// height, which the list notes once this pass is done.
    func drawing(_ row: Int) -> RowDrawing? {
        guard let layouts, rows.indices.contains(row) else { return nil }
        let item = rows[row]
        let layout = layouts.layout(item, width: width)
        if session?.height(of: item, width: width) != layout.height {
            session?.keep(layout.height, of: item, width: width)
            let rows = IndexSet(integer: row)
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                let kept = keeping()
                noteHeights(rows)
                restore(kept)
            }
        }
        return RowDrawing(
            row: item, parts: layout.parts, leading: column.leading + style.space.l, style: style,
            marks: matches?.marks(in: item, style: style), context: layouts.context)
    }

    // MARK: Heights

    private var width: CGFloat {
        max(min(view.visible.width - column.leading, column.width) - style.space.l * 2, 1)
    }

    /// `row`'s height at the list's width: the kept one, else laid out now and kept.
    private func height(_ row: Int) -> CGFloat {
        let item = rows[row]
        if let kept = session?.height(of: item, width: width) { return kept }
        let height = layouts?.layout(item, width: width).height ?? 0
        session?.keep(height, of: item, width: width)
        return height
    }

    /// The conversation's visible height, above the prompt box: an expanded tool block takes at most part of it.
    private var visibleHeight: CGFloat { max(view.visible.height - bottomInset, 1) }

    /// The rows from the end up until two screens are measured: the end is exact, whatever the rows above it
    /// estimate.
    private func measureTail() {
        let screen = view.visible.height
        var total: CGFloat = 0
        for row in rows.indices.reversed() {
            total += height(row) + style.spacing
            if total > screen * 2 + bottomInset { break }
        }
    }

    /// The rows around `row`, two screens each way: a place there lands among real heights.
    private func measure(around row: Int) {
        let screen = view.visible.height
        var above: CGFloat = 0
        var index = row
        while index > 0, above < screen * 2 {
            index -= 1
            above += height(index)
        }
        var below: CGFloat = 0
        index = row
        while index < rows.count, below < screen * 2 {
            below += height(index)
            index += 1
        }
    }

    private func measureAround(_ action: ConversationPosition.Action) {
        switch action {
        case .toPlace(let place): if let row = index[.entry(place.entry)] { measure(around: row) }
        case .toEnd, .by, .loadEarlier: measureTail()
        }
    }

    /// The rows between content `top` and `bottom`, by the list's current heights.
    private func measure(from top: CGFloat, to bottom: CGFloat) {
        let range = view.rows(in: CGRect(x: 0, y: top, width: 1, height: max(bottom - top, 1)))
        let changed = IndexSet(range.filter { session?.height(of: rows[$0], width: width) == nil })
        for row in changed { _ = height(row) }
        if !changed.isEmpty { noteHeights(changed) }
    }

    private func visibleRows(margin: CGFloat) -> Range<Int> {
        view.rows(in: view.visible.insetBy(dx: 0, dy: -margin))
    }

    private func isVisible(_ row: Int) -> Bool {
        visibleRows(margin: view.visible.height).contains(row)
    }

    private func noteHeights(_ rows: IndexSet) {
        own { view.heightsChanged(rows) }
    }

    /// A change the list makes to its view (heights, rows, a scroll): the view's scroll position changes inside it, and
    /// `scrolled` takes that for the list's own move, not one to answer by changing the view again while it's inside
    /// its own update (AppKit's "reentrant operation in its NSTableView delegate").
    private func own(_ change: () -> Void) {
        let was = moving
        moving = true
        defer { moving = was }
        change()
    }

    private func reload() {
        own { view.reload() }
    }

    private func reload(_ rows: IndexSet) {
        own { view.reload(rows) }
    }

    private func reindex() {
        index = Dictionary(rows.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { first, _ in first })
    }

    // MARK: Place

    /// What a change keeps: the end while following, else the visible top's entry and offset.
    private enum Kept {
        case end
        case place(ReadingSpot)
    }

    private func keeping() -> Kept? {
        // Before its frame, what it holds: its view's offsets mean nothing yet.
        if case .waiting(let target) = framing { return target }
        switch position.keeps {
        case .end: return .end
        case .top: return place().map(Kept.place)
        }
    }

    /// While reading, a change of `growth` in the prompt box's room keeps the content at the visible bottom where it
    /// was: the place moves by as much as the room changed.
    private func keepingForInset(_ growth: CGFloat) -> Kept? {
        switch keeping() {
        case .place(let place)?: .place(ReadingSpot(entry: place.entry, offset: place.offset + growth))
        case let kept: kept
        }
    }

    private func restore(_ kept: Kept?) {
        // Unframed, nothing to scroll: the first frame goes to what the list holds.
        if case .waiting = framing { return }
        own { view.settle() }
        switch kept {
        case .end?: scrollTo(furthest)
        case .place(let place)?:
            guard let row = index[.entry(place.entry)] else { return }
            scrollTo(view.top(of: row) + place.offset)
        case nil: break
        }
    }

    /// The entry at the visible top and how far into it, the gap above an entry counting as its.
    func place() -> ReadingSpot? {
        let top = view.visible.minY
        guard let row = view.row(at: max(top, 0)), rows.indices.contains(row) else { return nil }
        switch rows[row] {
        case .entry(let entry, _):
            return ReadingSpot(entry: entry.id, offset: top - view.top(of: row))
        case .tail, .end:
            // Past the entries: the last entry's place.
            guard let last = rows.lastIndex(where: { if case .entry = $0 { true } else { false } }),
                case .entry(let entry, _) = rows[last]
            else { return nil }
            return ReadingSpot(entry: entry.id, offset: top - view.top(of: last))
        }
    }

    private var furthest: CGFloat {
        max(view.contentHeight + bottomInset - view.visible.height, 0)
    }

    private var atEnd: Bool {
        furthest - view.visible.minY < 2
    }

    private func scrollTo(_ y: CGFloat) {
        own {
            view.settle()
            let top = min(max(y, 0), furthest)
            view.scroll(to: top)
            scrolledFromTop?(top)
        }
    }
}

/// How the list's rows changed, by their ids.
enum RowChanges: Equatable {
    /// The same rows; these ones' content changed.
    case content(IndexSet)
    /// Rows went (by their old places) and arrived (by their new ones); the rest kept their order, some with new content
    /// (by their new places).
    case rows(removed: IndexSet, inserted: IndexSet, changed: IndexSet)
    /// The rows can't be told apart by their ids and order: every one is asked for again.
    case everything

    init(from old: [ConversationRow], to new: [ConversationRow]) {
        let before = Dictionary(old.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { first, _ in first })
        let after = Set(new.map(\.id))
        let removed = IndexSet(old.indices.filter { !after.contains(old[$0].id) })
        let inserted = IndexSet(new.indices.filter { before[new[$0].id] == nil })
        let stayed = old.indices.filter { !removed.contains($0) }
        let stay = new.indices.filter { !inserted.contains($0) }
        guard before.count == old.count, after.count == new.count,
            stayed.elementsEqual(stay, by: { old[$0].id == new[$1].id })
        else {
            self = .everything
            return
        }
        let changed = IndexSet(zip(stayed, stay).filter { old[$0] != new[$1] }.map(\.1))
        self =
            removed.isEmpty && inserted.isEmpty
            ? .content(changed) : .rows(removed: removed, inserted: inserted, changed: changed)
    }
}

/// What one row draws: its placed parts, where its content starts across the row, and what its parts act through.
struct RowDrawing {
    let row: ConversationRow
    let parts: [PlacedPart]
    let leading: CGFloat
    let style: RowStyle
    /// What a search found in its texts.
    let marks: MatchMarks?
    let context: RowContext
}

/// The platform's list under `ConversationListController`: it lays its rows out at the controller's heights
/// (`rowHeight`), draws each row's `drawing`, and reports its scrolls (`scrolled`, `userScrolled`) and frame changes
/// (`frameChanged`). Its geometry is in content space, from the content's top.
@MainActor
protocol ConversationListView: AnyObject {
    /// The controller it reports to.
    var list: ConversationListController? { get set }
    /// The scrolling view itself, whose display paces a glide; nil for a list without views (a test's).
    var scrollView: PlatformView? { get }
    /// What shows of the content: its top is how far the list is scrolled; its size is the list's, the prompt box's
    /// room included.
    var visible: CGRect { get }
    /// The rows' total height.
    var contentHeight: CGFloat { get }
    /// Where `row` starts.
    func top(of row: Int) -> CGFloat
    /// The row at content `y`, if any.
    func row(at y: CGFloat) -> Int?
    /// The rows `rect` crosses.
    func rows(in rect: CGRect) -> Range<Int>
    /// Whether `row` has a view now.
    func isDrawn(_ row: Int) -> Bool
    /// `rows`' heights changed: the list lays itself out at the new ones.
    func heightsChanged(_ rows: IndexSet)
    /// Every row changed: the list asks for them again.
    func reload()
    /// `rows`' content changed: their views draw it again.
    func reload(_ rows: IndexSet)
    /// Rows went (`removed`, by their old places) and arrived (`inserted`, by their new ones), and others' content
    /// changed (`changed`, by their new places). The controller has the old rows until the list calls `take`, once.
    func update(removed: IndexSet, inserted: IndexSet, changed: IndexSet, take: () -> Void)
    /// The list's geometry takes the heights it was told now, before a place is read from it.
    func settle()
    /// Scrolls to content `y` at once. The user's scroll in progress (a flick's momentum) goes on.
    func scroll(to y: CGFloat)
    /// Stops the user's scroll in progress where it is (a drag, a flick's or a trackpad's momentum, a wheel's clicks):
    /// it moves the list no further.
    func stopUserScroll()
    /// The room the prompt box covers at the list's bottom.
    func inset(bottom: CGFloat)
}
