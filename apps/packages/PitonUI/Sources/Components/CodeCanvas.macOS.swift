#if os(macOS)
    import AppKit
    import PitonKit

    /// Code columns (`CodeColumn`) in one scroll view: they scroll down together, and each sideways by itself. Only the
    /// rows in view are laid out and drawn. A selection stays in its column.
    @MainActor
    final class CodeScrollView: NSScrollView {
        let canvas = CodeCanvasView()

        init() {
            super.init(frame: .zero)
            drawsBackground = false
            hasVerticalScroller = true
            autohidesScrollers = true
            automaticallyAdjustsContentInsets = false
            documentView = canvas
        }

        required init?(coder: NSCoder) { fatalError("not from a coder") }

        /// Its content's width changed: the window's, or a scroller took room.
        override func tile() {
            super.tile()
            canvas.arrange()
        }
    }

    @MainActor
    final class CodeCanvasView: NSView {
        private struct Pane {
            let column: CodeColumn
            /// Its place across the view, and how far it's scrolled sideways.
            var x: CGFloat = 0
            var width: CGFloat = 0
            var scrolled: CGFloat = 0
        }

        /// What a drag selects by: characters, words (a double click), or lines (a triple one).
        private enum Unit {
            case character, word, line
        }

        private struct Drag {
            let pane: Int
            let unit: Unit
            let anchor: CodeSelection
        }

        private var panes: [Pane] = []
        private var arrangement = CodeCanvasLayout.full
        /// Room above the first row and below the last.
        private var vertical: CGFloat = 0
        private var edge: (color: CGColor, width: CGFloat) = (.init(gray: 0, alpha: 0), 0)
        private var selected: (pane: Int, selection: CodeSelection)?
        private var drag: Drag?
        /// Goes on scrolling while a drag is held past the view's edge.
        private var dragging: Timer?
        /// The drag's last event: where the mouse is held.
        private var held: NSEvent?
        /// Opens a fold; nil when they don't open.
        var open: ((Int) -> Void)? { didSet { window?.invalidateCursorRects(for: self) } }
        /// Each column to VoiceOver.
        private var spoken: [CodeColumnElement] = []

        override var isFlipped: Bool { true }
        override class var isCompatibleWithResponsiveScrolling: Bool { true }

        /// Shows `columns`, with nothing selected: what was at the top stays there when they show the same code.
        func show(_ columns: [CodeColumn], layout: CodeCanvasLayout, vertical: CGFloat, edge: (CGColor, CGFloat)) {
            let old = panes
            let top = (enclosingScrollView?.contentView.bounds.minY ?? 0) - self.vertical
            panes = columns.enumerated().map { index, column in
                Pane(column: column, scrolled: old.indices.contains(index) ? old[index].scrolled : 0)
            }
            arrangement = layout
            self.vertical = vertical
            self.edge = (edge.0, edge.1)
            selected = nil
            endDrag()
            spoken = panes.indices.map { CodeColumnElement(canvas: self, pane: $0) }
            arrange()
            if top > 0, let before = old.last, let now = panes.last {
                let y = min(
                    now.column.place(of: top, from: before.column) + vertical, bounds.height - visibleRect.height)
                scroll(NSPoint(x: 0, y: max(y, 0)))
            }
            window?.invalidateCursorRects(for: self)
        }

        /// Sets the columns' places in the scroll view's width, and the height to theirs.
        func arrange() {
            guard let visible = enclosingScrollView?.contentView.bounds.size, visible.width > 0 else { return }
            let height = (panes.map(\.column.height).max() ?? 0) + vertical * 2
            let size = CGSize(width: visible.width, height: max(height, visible.height))
            if frame.size != size { super.setFrameSize(size) }
            for index in panes.indices {
                switch arrangement {
                case .full: (panes[index].x, panes[index].width) = (0, size.width)
                case .page(let most):
                    let width = min(most, size.width)
                    (panes[index].x, panes[index].width) = (((size.width - width) / 2).rounded(), width)
                case .sides:
                    let half = ((size.width - edge.width) / 2).rounded(.down)
                    (panes[index].x, panes[index].width) = (index == 0 ? 0 : size.width - half, half)
                }
                panes[index].scrolled = min(panes[index].scrolled, reach(index))
            }
            needsDisplay = true
        }

        /// How far a column scrolls sideways.
        private func reach(_ pane: Int) -> CGFloat { max(panes[pane].column.width - panes[pane].width, 0) }

        // MARK: Drawing

        override func draw(_ dirty: NSRect) {
            guard let context = NSGraphicsContext.current?.cgContext else { return }
            let highlight =
                window?.firstResponder === self
                ? NSColor.selectedTextBackgroundColor : NSColor.unemphasizedSelectedTextBackgroundColor
            for (index, pane) in panes.enumerated() {
                // The whole column across, whatever part is drawn: a hatch is placed from its edge.
                let area = CGRect(x: pane.x, y: dirty.minY, width: pane.width, height: dirty.height)
                let selection = selected.flatMap { $0.pane == index ? ($0.selection, highlight.cgColor) : nil }
                pane.column.draw(
                    in: context, area: area, origin: CGPoint(x: pane.x - pane.scrolled, y: vertical),
                    selection: selection)
            }
            context.setFillColor(edge.color)
            for x in edges { context.fill(CGRect(x: x, y: dirty.minY, width: edge.width, height: dirty.height)) }
        }

        private var edges: [CGFloat] {
            switch arrangement {
            case .full: []
            case .page(let most):
                bounds.width > most ? panes.flatMap { [$0.x, $0.x + $0.width - edge.width] } : []
            case .sides: panes.first.map { [$0.width] } ?? []
            }
        }

        // MARK: Scrolling

        override func scrollWheel(with event: NSEvent) {
            let point = convert(event.locationInWindow, from: nil)
            guard abs(event.scrollingDeltaX) > abs(event.scrollingDeltaY), let pane = pane(at: point.x) else {
                super.scrollWheel(with: event)
                return
            }
            scroll(pane, to: panes[pane].scrolled - event.scrollingDeltaX)
        }

        private func scroll(_ pane: Int, to offset: CGFloat) {
            let offset = min(max(offset, 0), reach(pane))
            guard offset != panes[pane].scrolled else { return }
            panes[pane].scrolled = offset
            needsDisplay = true
        }

        /// The columns' places across the view.
        var columns: [(x: CGFloat, width: CGFloat)] { panes.map { ($0.x, $0.width) } }

        private func fold(at point: CGPoint) -> Int? {
            guard open != nil, let pane = pane(at: point.x), point.x >= panes[pane].x,
                point.x <= panes[pane].x + panes[pane].width
            else { return nil }
            return panes[pane].column.fold(at: point.y - vertical)
        }

        private func pane(at x: CGFloat) -> Int? { panes.lastIndex { x >= $0.x } ?? panes.indices.first }

        // MARK: Selection

        var hasSelection: Bool { selected.map { !$0.selection.isEmpty } ?? false }

        /// It takes the keyboard only with text selected, so a plain click leaves it with the field that has it.
        override var acceptsFirstResponder: Bool { hasSelection }

        private func select(_ selection: CodeSelection, in pane: Int) {
            selected = (pane, selection)
            if hasSelection, window?.firstResponder !== self { window?.makeFirstResponder(self) }
            needsDisplay = true
        }

        override func resignFirstResponder() -> Bool {
            guard super.resignFirstResponder() else { return false }
            selected = nil
            needsDisplay = true
            return true
        }

        private func position(of event: NSEvent, in pane: Int) -> CodePosition {
            let point = convert(event.locationInWindow, from: nil)
            return panes[pane].column.position(
                at: CGPoint(x: point.x - panes[pane].x + panes[pane].scrolled, y: point.y - vertical))
        }

        private func selection(at position: CodePosition, by unit: Unit, in pane: Int) -> CodeSelection {
            let rows = panes[pane].column.rows
            return switch unit {
            case .character: CodeSelection(position, position)
            case .word: .word(at: position, in: rows)
            case .line: rows.isEmpty ? CodeSelection(position, position) : .row(position.row, in: rows)
            }
        }

        override func mouseDown(with event: NSEvent) {
            let point = convert(event.locationInWindow, from: nil)
            if let open, let fold = fold(at: point) {
                open(fold)
                return
            }
            guard let pane = pane(at: point.x) else { return }
            let position = position(of: event, in: pane)
            if event.modifierFlags.contains(.shift), let selected, selected.pane == pane {
                // From the end further from the click.
                let start = selected.selection.start
                let anchor = position < start ? selected.selection.end : start
                drag = Drag(pane: pane, unit: .character, anchor: CodeSelection(anchor, anchor))
                select(CodeSelection(anchor, position), in: pane)
                return
            }
            let unit: Unit =
                switch event.clickCount {
                case ...1: .character
                case 2: .word
                default: .line
                }
            let anchor = selection(at: position, by: unit, in: pane)
            drag = Drag(pane: pane, unit: unit, anchor: anchor)
            select(anchor, in: pane)
        }

        override func mouseDragged(with event: NSEvent) {
            guard let drag else { return }
            held = event
            extend(drag, to: event)
            // The mouse can rest past the edge: no more events come, and it goes on scrolling.
            dragging?.invalidate()
            dragging = nil
            guard !visibleRect.contains(convert(event.locationInWindow, from: nil)) else { return }
            let timer = Timer(timeInterval: 0.03, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, let drag = self.drag, let held = self.held else { return }
                    self.extend(drag, to: held)
                }
            }
            RunLoop.main.add(timer, forMode: .common)
            dragging = timer
        }

        private func extend(_ drag: Drag, to event: NSEvent) {
            autoscroll(with: event)
            let point = convert(event.locationInWindow, from: nil)
            let pane = panes[drag.pane]
            // Past the column's edge it scrolls sideways, as past the view's it scrolls down.
            if point.x < pane.x { scroll(drag.pane, to: pane.scrolled + point.x - pane.x) }
            if point.x > pane.x + pane.width {
                scroll(drag.pane, to: pane.scrolled + point.x - pane.x - pane.width)
            }
            let here = selection(at: position(of: event, in: drag.pane), by: drag.unit, in: drag.pane)
            select(drag.anchor.union(here), in: drag.pane)
        }

        override func mouseUp(with event: NSEvent) { endDrag() }

        private func endDrag() {
            drag = nil
            held = nil
            dragging?.invalidate()
            dragging = nil
        }

        @objc func copy(_ sender: Any?) {
            guard hasSelection, let selected else { return }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(
                selected.selection.text(in: panes[selected.pane].column.rows), forType: .string)
        }

        override func selectAll(_ sender: Any?) {
            guard let pane = selected?.pane ?? panes.indices.last else { return }
            select(.all(panes[pane].column.rows), in: pane)
        }

        override func resetCursorRects() {
            let visible = visibleRect
            addCursorRect(visible, cursor: .iBeam)
            guard open != nil else { return }
            for pane in panes {
                let map = pane.column.map
                for row in map.rows(from: visible.minY - vertical, to: visible.maxY - vertical)
                where pane.column.fold(at: map.top(of: row)) != nil {
                    let bar = CGRect(
                        x: pane.x, y: map.top(of: row) + vertical, width: pane.width,
                        height: map.top(of: row + 1) - map.top(of: row))
                    addCursorRect(bar.intersection(visible), cursor: .pointingHand)
                }
            }
        }

        // MARK: Accessibility

        override func isAccessibilityElement() -> Bool { false }
        override func accessibilityChildren() -> [Any]? { spoken }

        fileprivate func column(_ pane: Int) -> CodeColumn? { panes.indices.contains(pane) ? panes[pane].column : nil }

        fileprivate func selection(in pane: Int) -> CodeSelection? {
            selected.flatMap { $0.pane == pane ? $0.selection : nil }
        }

        fileprivate func speechSelects(_ selection: CodeSelection, in pane: Int) {
            if panes.indices.contains(pane) { select(selection, in: pane) }
        }

        /// `box` of a column on the screen.
        fileprivate func screen(_ box: CGRect, in pane: Int) -> NSRect {
            guard let window, panes.indices.contains(pane) else { return .zero }
            let own = box.offsetBy(dx: panes[pane].x - panes[pane].scrolled, dy: vertical)
            return window.convertToScreen(convert(own, to: nil))
        }

        fileprivate func screenFrame(of pane: Int) -> NSRect {
            guard let window, panes.indices.contains(pane) else { return .zero }
            let frame = CGRect(x: panes[pane].x, y: 0, width: panes[pane].width, height: bounds.height)
            return window.convertToScreen(convert(frame.intersection(visibleRect), to: nil))
        }

        /// The rows in view.
        fileprivate func shownRows(of pane: Int) -> Range<Int> {
            column(pane)?.map.rows(from: visibleRect.minY - vertical, to: visibleRect.maxY - vertical) ?? 0..<0
        }
    }

    /// A column of a canvas as VoiceOver reads it: read-only text, by line, word, or character.
    private final class CodeColumnElement: NSAccessibilityElement {
        private weak var canvas: CodeCanvasView?
        private let pane: Int

        @MainActor
        init(canvas: CodeCanvasView, pane: Int) {
            self.canvas = canvas
            self.pane = pane
            super.init()
        }

        /// Accessibility asks on the main thread.
        private func ask<T: Sendable>(
            _ none: T, _ body: @MainActor @Sendable (CodeCanvasView, CodeColumn, Int) -> T
        ) -> T {
            let (canvas, pane) = (canvas, pane)
            return MainActor.assumeIsolated {
                guard let canvas, let column = canvas.column(pane) else { return none }
                return body(canvas, column, pane)
            }
        }

        @MainActor private static func selection(_ range: NSRange, in column: CodeColumn) -> CodeSelection {
            CodeSelection(column.position(of: range.location), column.position(of: NSMaxRange(range)))
        }

        @MainActor private static func range(_ selection: CodeSelection, in column: CodeColumn) -> NSRange {
            let start = column.index(of: selection.start)
            return NSRange(location: start, length: column.index(of: selection.end) - start)
        }

        override func isAccessibilityElement() -> Bool { true }
        override func accessibilityRole() -> NSAccessibility.Role? { .textArea }
        override func accessibilityLabel() -> String? { "Code" }
        override func accessibilityParent() -> Any? { canvas }
        override func accessibilityFrame() -> NSRect { ask(.zero) { canvas, _, pane in canvas.screenFrame(of: pane) } }
        override func accessibilityValue() -> Any? { ask("") { _, column, _ in column.string(in: .all(column.rows)) } }
        override func accessibilityNumberOfCharacters() -> Int { ask(0) { _, column, _ in column.length } }

        override func accessibilityVisibleCharacterRange() -> NSRange {
            ask(NSRange()) { canvas, column, pane in
                let rows = canvas.shownRows(of: pane)
                guard let last = rows.last else { return NSRange() }
                let start = column.starts[rows.lowerBound]
                return NSRange(location: start, length: min(column.starts[last + 1], column.length) - start)
            }
        }

        override func accessibilitySelectedTextRange() -> NSRange {
            ask(NSRange()) { canvas, column, pane in
                canvas.selection(in: pane).map { Self.range($0, in: column) } ?? NSRange()
            }
        }

        override func setAccessibilitySelectedTextRange(_ range: NSRange) {
            ask(()) { canvas, column, pane in canvas.speechSelects(Self.selection(range, in: column), in: pane) }
        }

        override func accessibilitySelectedText() -> String? {
            ask("") { canvas, column, pane in canvas.selection(in: pane).map { column.string(in: $0) } ?? "" }
        }

        override func accessibilityString(for range: NSRange) -> String? {
            ask("") { _, column, _ in column.string(in: Self.selection(range, in: column)) }
        }

        override func accessibilityLine(for index: Int) -> Int {
            ask(0) { _, column, _ in column.position(of: index).row }
        }

        override func accessibilityRange(forLine line: Int) -> NSRange {
            ask(NSRange()) { _, column, _ in
                guard column.rows.indices.contains(line) else { return NSRange() }
                let start = column.starts[line]
                return NSRange(location: start, length: min(column.starts[line + 1], column.length) - start)
            }
        }

        override func accessibilityRange(for index: Int) -> NSRange {
            ask(NSRange()) { _, column, _ in
                index < column.length
                    ? (column.string(in: .all(column.rows)) as NSString).rangeOfComposedCharacterSequence(at: index)
                    : NSRange(location: index, length: 0)
            }
        }

        override func accessibilityFrame(for range: NSRange) -> NSRect {
            ask(.zero) { canvas, column, pane in
                let selection = Self.selection(range, in: column)
                let boxes = column.boxes(of: selection, edge: column.width)
                return canvas.screen(boxes.reduce(boxes.first ?? .zero) { $0.union($1) }, in: pane)
            }
        }
    }
#endif
