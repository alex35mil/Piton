#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI

    /// The Mac's conversation list: an `NSTableView` at the heights `ConversationListController` gives it, each row a
    /// `MessageRowView`. It reports its scrolls, the user's scroll gestures, and its frame; the controller decides the
    /// rest.
    @MainActor
    final class ConversationTable: NSObject, NSTableViewDataSource, NSTableViewDelegate, ConversationListView {
        let scroll = ConversationScrollView()
        let table = NSTableView()
        weak var list: ConversationListController?

        override init() {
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
            scroll.phases = { [weak self] phase in
                switch phase {
                case .began: self?.list?.userScrolled(.began)
                case .ended: self?.list?.userScrolled(.ended)
                }
            }
            scroll.contextClick = { [weak self] event in
                guard let self else { return false }
                return contextClick(at: table.convert(event.locationInWindow, from: nil))
            }
        }

        @objc private func boundsChanged() { list?.scrolled() }

        @objc private func frameChanged() { list?.frameChanged() }

        // MARK: ConversationListView

        private var clip: NSClipView { scroll.contentView }

        var scrollView: PlatformView? { scroll }

        var visible: CGRect { clip.bounds }

        var contentHeight: CGFloat { table.frame.height }

        func top(of row: Int) -> CGFloat { table.rect(ofRow: row).minY }

        func row(at y: CGFloat) -> Int? {
            let row = table.row(at: NSPoint(x: 1, y: y))
            return row >= 0 ? row : nil
        }

        func rows(in rect: CGRect) -> Range<Int> {
            let range = table.rows(in: rect)
            return range.location..<(range.location + range.length)
        }

        func isDrawn(_ row: Int) -> Bool {
            table.view(atColumn: 0, row: row, makeIfNecessary: false) != nil
        }

        func heightsChanged(_ rows: IndexSet) {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0
                table.noteHeightOfRows(withIndexesChanged: rows)
            }
        }

        func reload() { table.reloadData() }

        func reload(_ rows: IndexSet) { table.reloadData(forRowIndexes: rows, columnIndexes: [0]) }

        func update(removed: IndexSet, inserted: IndexSet, changed: IndexSet, take: () -> Void) {
            take()
            table.reloadData()
        }

        func settle() { table.tile() }

        func scroll(to y: CGFloat) {
            clip.scroll(to: NSPoint(x: 0, y: y))
            scroll.reflectScrolledClipView(clip)
        }

        func stopUserScroll() { scroll.stopGesture() }

        func inset(bottom: CGFloat) {
            scroll.contentInsets = NSEdgeInsets(top: 0, left: 0, bottom: bottom, right: 0)
        }

        // MARK: Table

        func numberOfRows(in tableView: NSTableView) -> Int { list?.rows.count ?? 0 }

        func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
            list?.rowHeight(row) ?? 1
        }

        func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
            guard let drawing = list?.drawing(row) else { return nil }
            let view =
                tableView.makeView(withIdentifier: Self.cell, owner: nil) as? MessageRowView ?? MessageRowView()
            view.identifier = Self.cell
            view.show(drawing)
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
    final class ConversationScrollView: NSScrollView, OffersQuotes, OffersReferences {
        var quoting: QuoteOffer?
        var references: ReferenceOffer?

        enum Phase {
            case began, ended
        }

        var phases: ((Phase) -> Void)?
        /// A right-click (or a Control-click) in the list: true when a row's card took it as its menu.
        var contextClick: ((NSEvent) -> Bool)?
        private var gesture = Gesture.idle
        private var monitor: Any?

        /// The user's scroll gesture.
        private enum Gesture {
            case idle
            /// Under way; `pause` ends it once its events stop coming.
            case scrolling(pause: DispatchWorkItem)
            /// The list stopped it (`stopGesture`): the rest of it, its momentum included, moves nothing until a new
            /// one begins.
            case stopped
        }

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
            // A new gesture: fingers touching the trackpad, or a mouse wheel's click (no phases).
            let begins =
                event.phase.contains(.began) || event.phase.contains(.mayBegin)
                || (event.phase == [] && event.momentumPhase == [])
            switch gesture {
            case .stopped where !begins:
                // The stopped gesture's end still reaches the scroll view, so its live scroll ends; nothing else does.
                let ends =
                    event.phase.contains(.ended) || event.phase.contains(.cancelled)
                    || event.momentumPhase.contains(.ended) || event.momentumPhase.contains(.cancelled)
                if ends { super.scrollWheel(with: event) }
                return
            case .idle, .stopped:
                super.scrollWheel(with: event)
                phases?(.began)
            case .scrolling(let pause):
                super.scrollWheel(with: event)
                pause.cancel()
            }
            // A gesture ends when its momentum does; a mouse wheel's clicks have no phases, so a pause ends them.
            let ended =
                event.momentumPhase == .ended || event.momentumPhase == .cancelled
                || (event.phase == .ended && event.momentumPhase == [])
            let pause = DispatchWorkItem { [weak self] in self?.end() }
            gesture = .scrolling(pause: pause)
            DispatchQueue.main.asyncAfter(deadline: .now() + (ended ? 0.05 : 0.25), execute: pause)
        }

        /// Stops the user's gesture in progress: its remaining events (a trackpad's momentum) are ignored, and its end,
        /// which no longer moves the list, isn't reported.
        func stopGesture() {
            switch gesture {
            case .scrolling(let pause):
                pause.cancel()
                gesture = .stopped
            case .idle, .stopped:
                break
            }
        }

        private func end() {
            switch gesture {
            case .scrolling:
                gesture = .idle
                phases?(.ended)
            case .idle, .stopped:
                break
            }
        }
    }
#endif
