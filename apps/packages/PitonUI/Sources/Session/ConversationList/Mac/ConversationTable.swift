#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI

    /// The Mac's conversation list: an `NSTableView` whose row heights the list owns. Each row's height comes from its
    /// layout (`RowLayouts`), computed without a view and kept per session and width (`SessionRows`), so its end is
    /// real: it opens at the end by measuring from the last row up before it shows, and keeps its place as an entry and
    /// an offset into it. Rows that change height above the place move the offset by as much in the same pass, so what
    /// shows doesn't move. Who moves it is `ConversationPosition`'s.
    @MainActor
    final class ConversationTable: NSObject, NSTableViewDataSource, NSTableViewDelegate {
        let scroll = ConversationScrollView()
        let table = NSTableView()
        private(set) var rows: [ConversationRow] = []
        private var index: [RowID: Int] = [:]
        private var session: SessionRows?
        private(set) var position = ConversationPosition.starting(.end).0
        private var style: RowStyle
        /// The session's rows' layouts: its context's (what's expanded, a fetched output) and the style's.
        private var layouts: RowLayouts?
        /// The column: where the rows' content starts across the list, and how wide it is.
        private var column = ConversationColumn.unbounded
        private var bottomInset: CGFloat = 0
        /// The list moving itself: its own scrolls aren't the user's.
        private var moving = false
        /// Whether the list has a real frame to place its rows in. A return rebuilds the conversation's view, so the list
        /// is shown before it has one: until then it holds what it was asked to reach, and reads no place from its view
        /// (its offsets are among rows laid out in no space).
        private var framing = Framing.waiting(.end)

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

        init(style: RowStyle) {
            self.style = style
            super.init()
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("rows"))
            column.resizingMask = .autoresizingMask
            table.addTableColumn(column)
            table.headerView = nil
            table.style = .plain
            table.intercellSpacing = .zero
            table.backgroundColor = .clear
            table.selectionHighlightStyle = .none
            table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
            table.usesAutomaticRowHeights = false
            table.focusRingType = .none
            table.dataSource = self
            table.delegate = self
            scroll.documentView = table
            scroll.drawsBackground = false
            scroll.hasVerticalScroller = false
            scroll.hasHorizontalScroller = false
            scroll.automaticallyAdjustsContentInsets = false
            scroll.contentView.postsBoundsChangedNotifications = true
            NotificationCenter.default.addObserver(
                self, selector: #selector(boundsChanged), name: NSView.boundsDidChangeNotification,
                object: scroll.contentView)
            scroll.postsFrameChangedNotifications = true
            NotificationCenter.default.addObserver(
                self, selector: #selector(frameChanged), name: NSView.frameDidChangeNotification, object: scroll)
            scroll.phases = { [weak self] phase in self?.userPhase(phase) }
            scroll.contextClick = { [weak self] event in
                guard let self else { return false }
                return contextClick(at: table.convert(event.locationInWindow, from: nil))
            }
        }

        // MARK: Showing a session

        /// Shows `session`'s `rows` in `context`, starting as `start` says (its kept place, a saved spot, or its end).
        func show(session: SessionRows, rows: [ConversationRow], start: ConversationPosition.Start) {
            self.session = session
            session.use(style)
            layouts = RowLayouts(context: session.context, style: style)
            session.context.changed = { [weak self] id in self?.remeasure(id) }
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
        /// measured: the rows it sized lose their heights, and the table is told of the ones it has.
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
        private var hasFrame: Bool { clip.bounds.width > 0 && clip.bounds.height > 0 }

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
            let sameIDs = new.map(\.id) == rows.map(\.id)
            let changed = sameIDs ? IndexSet(new.indices.filter { new[$0] != rows[$0] }) : IndexSet()
            rows = new
            reindex()
            layouts?.prune(keeping: Set(index.keys))
            if sameIDs {
                guard !changed.isEmpty else { return }
                let visible = IndexSet(changed.filter(isVisible))
                for row in visible { _ = height(row) }
                noteHeights(changed)
                // The rows on screen draw their new content; the others draw it when they come into view.
                let drawn = IndexSet(visible.filter { table.view(atColumn: 0, row: $0, makeIfNecessary: false) != nil })
                if !drawn.isEmpty { reload(drawn) }
            } else {
                measureTail()
                if case .place(let place)? = kept, let row = index[.entry(place.entry)] { measure(around: row) }
                reload()
            }
            restore(kept)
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

        /// The column moved or changed width, or the prompt box's room changed.
        func place(column: ConversationColumn, bottomInset: CGFloat) {
            let widthChanged = column.width != self.column.width || column.leading != self.column.leading
            let insetChanged = bottomInset != self.bottomInset
            guard widthChanged || insetChanged else { return }
            // Before its frame, what it holds stays as it is: the box's room changes no place yet.
            let kept: Kept? =
                switch framing {
                case .waiting(let target): target
                case .framed: keepingForInset(bottomInset - self.bottomInset)
                }
            self.column = column
            self.bottomInset = bottomInset
            scroll.contentInsets = NSEdgeInsets(top: 0, left: 0, bottom: bottomInset, right: 0)
            if insetChanged { visibleHeightChanged() }
            if widthChanged { remeasureForWidth(kept) }
            restore(kept)
        }

        // MARK: Events

        /// The ↓ button, a sent message, a keyboard move, or news of older history.
        func handle(_ event: ConversationPosition.Event) {
            let before = position
            let action = position.handle(event)
            if let action { perform(action) }
            if position != before { changed?(position) }
            switch event {
            case .hasEarlier, .loadedEarlier: askIfNearTop()
            case .follow, .userScrolling, .userIdle, .landed, .move, .nearTop, .located: break
            }
        }

        /// Older history is asked for when the visible top is within a screen of the content's top. A scroll there asks;
        /// so does learning there is older history, or a page landing, while the top already is there: a conversation
        /// shorter than its frame (a new session's) never scrolls, and asked for nothing.
        private func askIfNearTop() {
            guard case .framed = framing, clip.bounds.minY < clip.bounds.height else { return }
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
                scrollTo(table.rect(ofRow: row).minY + place.offset)
                land()
            case .by(let points):
                let target = clip.bounds.minY + points
                // The rows the move brings into view, measured before it lands there.
                measure(from: max(target - clip.bounds.height, 0), to: target + clip.bounds.height * 2)
                scrollTo(target)
                land()
            case .loadEarlier:
                loadEarlier?()
            }
        }

        /// A move the list made came to rest: where it landed decides the mode.
        private func land() {
            handle(.landed(atEnd: atEnd, place: place()))
        }

        // MARK: The user's scroll

        private func userPhase(_ phase: ConversationScrollView.Phase) {
            switch phase {
            case .began:
                handle(.userScrolling)
            case .ended:
                handle(.userIdle(atEnd: atEnd, place: place()))
            }
        }

        @objc private func boundsChanged() {
            let clip = clip.bounds
            scrolledFromTop?(clip.minY)
            // Near the top, by the user's scroll or a move the list made for the keyboard: older history is asked for.
            if clip.minY < clip.height { handle(.nearTop) }
            guard !moving else { return }
            switch framing {
            case .waiting: return
            case .framed: break
            }
            // Rows coming into view (and a screen past) get their heights, the place kept.
            let missing = IndexSet(
                visibleRows(margin: clip.height).filter { session?.height(of: rows[$0], width: width) == nil })
            if !missing.isEmpty {
                let kept = keeping()
                for row in missing { _ = height(row) }
                noteHeights(missing)
                restore(kept)
            }
        }

        /// The width the rows were last measured at: the list is made before it has a frame (a return rebuilds the
        /// conversation's view), so its first real frame changes it.
        private var measuredWidth: CGFloat = 0

        @objc private func frameChanged() {
            switch framing {
            case .waiting(let target):
                // The first frame: the rows around what the list holds are measured, and it goes there.
                guard hasFrame else { return }
                framing = .framed
                visibleHeightChanged()
                remeasureForWidth(target)
                restore(target)
                askIfNearTop()
            case .framed:
                // The window resized: a new width measures the rows around the end or the place again before anything
                // shows; a new height measures the rows it sizes, and keeps the end or the place.
                let kept = keeping()
                visibleHeightChanged()
                if width != measuredWidth { remeasureForWidth(kept) }
                restore(kept)
            }
        }

        /// The rows around what the list keeps, measured at the current width, and the table told their heights.
        private func remeasureForWidth(_ kept: Kept?) {
            guard clip.bounds.width > 0 else { return }
            measuredWidth = width
            measureTail()
            if case .place(let place)? = kept, let row = index[.entry(place.entry)] { measure(around: row) }
            reload()
        }

        // MARK: Heights

        private var clip: NSClipView { scroll.contentView }
        private var width: CGFloat { max(min(clip.bounds.width - column.leading, column.width) - style.space.l * 2, 1) }

        /// `row`'s height at the list's width: the kept one, else laid out now and kept.
        private func height(_ row: Int) -> CGFloat {
            let item = rows[row]
            if let kept = session?.height(of: item, width: width) { return kept }
            let height = layouts?.layout(item, width: width).height ?? 0
            session?.keep(height, of: item, width: width)
            return height
        }

        /// The conversation's visible height, above the prompt box: an expanded tool block takes at most part of it.
        private var visibleHeight: CGFloat { max(clip.bounds.height - bottomInset, 1) }

        /// The rows from the end up until two screens are measured: the end is exact, whatever the rows above it
        /// estimate.
        private func measureTail() {
            var total: CGFloat = 0
            for row in rows.indices.reversed() {
                total += height(row) + style.spacing
                if total > clip.bounds.height * 2 + bottomInset { break }
            }
        }

        /// The rows around `row`, two screens each way: a place there lands among real heights.
        private func measure(around row: Int) {
            var above: CGFloat = 0
            var index = row
            while index > 0, above < clip.bounds.height * 2 {
                index -= 1
                above += height(index)
            }
            var below: CGFloat = 0
            index = row
            while index < rows.count, below < clip.bounds.height * 2 {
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

        /// The rows between content `top` and `bottom`, by the table's current heights.
        private func measure(from top: CGFloat, to bottom: CGFloat) {
            let range = table.rows(in: NSRect(x: 0, y: top, width: 1, height: max(bottom - top, 1)))
            guard range.length > 0 else { return }
            let changed = IndexSet(
                (range.location..<range.location + range.length).filter {
                    session?.height(of: rows[$0], width: width) == nil
                })
            for row in changed { _ = height(row) }
            if !changed.isEmpty { noteHeights(changed) }
        }

        private func visibleRows(margin: CGFloat) -> Range<Int> {
            let rect = clip.bounds.insetBy(dx: 0, dy: -margin)
            let range = table.rows(in: rect)
            return range.location..<(range.location + range.length)
        }

        private func isVisible(_ row: Int) -> Bool {
            visibleRows(margin: clip.bounds.height).contains(row)
        }

        private func noteHeights(_ rows: IndexSet) {
            own {
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0
                    table.noteHeightOfRows(withIndexesChanged: rows)
                }
            }
        }

        /// A change the list makes to its table (heights, rows, a scroll): the clip view's bounds change inside it, and
        /// `boundsChanged` takes that for the list's own move, not one to answer by changing the table again while it's
        /// inside its own update (AppKit's "reentrant operation in its NSTableView delegate").
        private func own(_ change: () -> Void) {
            let was = moving
            moving = true
            defer { moving = was }
            change()
        }

        private func reload() {
            own { table.reloadData() }
        }

        private func reload(_ rows: IndexSet) {
            own { table.reloadData(forRowIndexes: rows, columnIndexes: [0]) }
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
            own { table.tile() }
            switch kept {
            case .end?: scrollTo(furthest)
            case .place(let place)?:
                guard let row = index[.entry(place.entry)] else { return }
                scrollTo(table.rect(ofRow: row).minY + place.offset)
            case nil: break
            }
        }

        /// The entry at the visible top and how far into it, the gap above an entry counting as its.
        func place() -> ReadingSpot? {
            let top = clip.bounds.minY
            let row = table.row(at: NSPoint(x: 1, y: max(top, 0)))
            guard rows.indices.contains(row) else { return nil }
            switch rows[row] {
            case .entry(let entry, _):
                return ReadingSpot(entry: entry.id, offset: top - table.rect(ofRow: row).minY)
            case .tail, .end:
                // Past the entries: the last entry's place.
                guard let last = rows.lastIndex(where: { if case .entry = $0 { true } else { false } }),
                    case .entry(let entry, _) = rows[last]
                else { return nil }
                return ReadingSpot(entry: entry.id, offset: top - table.rect(ofRow: last).minY)
            }
        }

        private var furthest: CGFloat {
            max(table.frame.height + bottomInset - clip.bounds.height, 0)
        }

        private var atEnd: Bool {
            furthest - clip.bounds.minY < 2
        }

        private func scrollTo(_ y: CGFloat) {
            let was = moving
            moving = true
            defer { moving = was }
            table.tile()
            let top = min(max(y, 0), furthest)
            clip.scroll(to: NSPoint(x: 0, y: top))
            scroll.reflectScrolledClipView(clip)
            scrolledFromTop?(top)
        }

        // MARK: Table

        func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

        func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
            let item = rows[row]
            let spacing: CGFloat =
                switch item {
                case .end: 0
                case .entry, .tail: style.spacing
                }
            let height = session?.height(of: item, width: width) ?? session?.estimate(width: width) ?? 120
            return max(height + spacing, 1)
        }

        func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
            guard let layouts else { return nil }
            let item = rows[row]
            let view =
                tableView.makeView(withIdentifier: Self.cell, owner: nil) as? MessageRowView ?? MessageRowView()
            view.identifier = Self.cell
            let layout = layouts.layout(item, width: width)
            if session?.height(of: item, width: width) != layout.height {
                // A row first drawn at an estimate: its height now, kept; the list notes it once this pass is done.
                session?.keep(layout.height, of: item, width: width)
                let rows = IndexSet(integer: row)
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    let kept = keeping()
                    noteHeights(rows)
                    restore(kept)
                }
            }
            view.show(
                item, parts: layout.parts, leading: column.leading + style.space.l, style: style,
                context: layouts.context)
            return view
        }

        func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }

        private static let cell = NSUserInterfaceItemIdentifier("message")

        /// A right-click on a card with a menu (a queued or pending message's) opens it there.
        func contextClick(at point: NSPoint) -> Bool {
            let row = table.row(at: point)
            guard row >= 0, let view = table.view(atColumn: 0, row: row, makeIfNecessary: false) as? MessageRowView
            else { return false }
            return view.contextClick(at: view.convert(point, from: table))
        }
    }

    /// The conversation's scroll view: it reports the user's scroll gestures (a wheel, a trackpad, its momentum, the
    /// scroll bar), which only the user makes.
    final class ConversationScrollView: NSScrollView {
        enum Phase {
            case began, ended
        }

        var phases: ((Phase) -> Void)?
        /// A right-click (or a Control-click) in the list: true when a row's card took it as its menu.
        var contextClick: ((NSEvent) -> Bool)?
        private var scrolling = false
        private var idle: DispatchWorkItem?
        private var monitor: Any?

        /// The window's context clicks over the list, seen before its views (as `pitonContextMenu`'s monitor does): a
        /// card with a menu takes it; anything else goes on (the text's own menu).
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let monitor { NSEvent.removeMonitor(monitor) }
            monitor = nil
            guard window != nil else { return }
            monitor = NSEvent.addLocalMonitorForEvents(matching: [.rightMouseDown, .leftMouseDown]) {
                [weak self] event in
                let taken = MainActor.assumeIsolated { () -> Bool in
                    guard let self, event.window === self.window else { return false }
                    let context =
                        event.type == .rightMouseDown
                        || (event.type == .leftMouseDown
                            && event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .control)
                    guard context, self.bounds.contains(self.convert(event.locationInWindow, from: nil)) else {
                        return false
                    }
                    return self.contextClick?(event) == true
                }
                return taken ? nil : event
            }
        }

        override func scrollWheel(with event: NSEvent) {
            super.scrollWheel(with: event)
            if !scrolling {
                scrolling = true
                phases?(.began)
            }
            // A gesture ends when its momentum does; a mouse wheel's clicks have no phases, so a pause ends them.
            idle?.cancel()
            let ended =
                event.momentumPhase == .ended || event.momentumPhase == .cancelled
                || (event.phase == .ended && event.momentumPhase == [])
            let work = DispatchWorkItem { [weak self] in self?.end() }
            idle = work
            DispatchQueue.main.asyncAfter(deadline: .now() + (ended ? 0.05 : 0.25), execute: work)
        }

        private func end() {
            guard scrolling else { return }
            scrolling = false
            phases?(.ended)
        }
    }
#endif
