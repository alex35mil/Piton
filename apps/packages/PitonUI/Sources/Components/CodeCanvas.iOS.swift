#if os(iOS)
    import PitonKit
    import UIKit

    /// Code columns (`CodeColumn`) in one scroll view: they scroll down together, and each sideways by itself. Only the
    /// rows in view are laid out and drawn. A selection stays in its column.
    final class CodeCanvasView: UIScrollView {
        private var panes: [CodePaneView] = []
        private var lines: [UIView] = []
        private var arrangement = CodeCanvasLayout.full
        private var vertical: CGFloat = 0
        private var edgeWidth: CGFloat = 0
        /// Opens a fold; nil when they don't open.
        var open: ((Int) -> Void)? { didSet { for pane in panes { pane.open = open } } }

        /// Shows `columns`, with nothing selected: what was at the top stays there when they show the same code.
        func show(_ columns: [CodeColumn], layout: CodeCanvasLayout, vertical: CGFloat, edge: (CGColor, CGFloat)) {
            let old = panes
            let top = contentOffset.y - self.vertical
            for view in panes + lines { view.removeFromSuperview() }
            panes = columns.map(CodePaneView.init)
            arrangement = layout
            self.vertical = vertical
            edgeWidth = edge.1
            for pane in panes {
                pane.open = open
                addSubview(pane)
            }
            let count =
                switch layout {
                case .full: 0
                case .page: 2
                case .sides: 1
                }
            lines = (0..<count).map { _ in
                let line = UIView()
                line.backgroundColor = UIColor(cgColor: edge.0)
                line.isUserInteractionEnabled = false
                addSubview(line)
                return line
            }
            setNeedsLayout()
            if top > 0, let before = old.last, let now = panes.last {
                layoutIfNeeded()
                let y = now.column.place(of: top, from: before.column) + vertical
                contentOffset.y = min(max(y, 0), max(contentSize.height - bounds.height, 0))
                for (pane, was) in zip(panes, old) where panes.count == old.count {
                    pane.contentOffset.x = min(was.contentOffset.x, max(pane.contentSize.width - pane.bounds.width, 0))
                }
            }
        }

        /// The columns' places across the view.
        var columns: [(x: CGFloat, width: CGFloat)] { panes.map { ($0.frame.minX, $0.frame.width) } }

        /// Runs for every step of a scroll too: the panes draw what's come into view.
        override func layoutSubviews() {
            super.layoutSubviews()
            let height = panes.map(\.column.height).max() ?? 0
            let size = CGSize(width: bounds.width, height: height + vertical * 2)
            if contentSize != size { contentSize = size }
            let shown = CGRect(x: 0, y: bounds.minY - vertical, width: bounds.width, height: bounds.height)
            for (index, pane) in panes.enumerated() {
                let (x, width): (CGFloat, CGFloat) =
                    switch arrangement {
                    case .full: (0, bounds.width)
                    case .page(let most):
                        (((bounds.width - min(most, bounds.width)) / 2).rounded(), min(most, bounds.width))
                    case .sides:
                        (
                            index == 0 ? 0 : ((bounds.width + edgeWidth) / 2).rounded(.up),
                            ((bounds.width - edgeWidth) / 2).rounded(.down)
                        )
                    }
                pane.frame = CGRect(x: x, y: vertical, width: width, height: height)
                pane.show(from: shown.minY, to: shown.maxY)
            }
            // The lines reach past both ends, where the view bounces.
            for (index, line) in lines.enumerated() {
                let x: CGFloat
                switch arrangement {
                case .full: x = 0
                case .page(let most):
                    line.isHidden = bounds.width <= most
                    x = index == 0 ? panes[0].frame.minX : panes[0].frame.maxX - edgeWidth
                case .sides: x = panes[0].frame.maxX
                }
                line.frame = CGRect(x: x, y: bounds.minY, width: edgeWidth, height: bounds.height)
            }
        }
    }

    /// One column, scrolling sideways: its text (`CodeTextView`, as large as the column, drawing nothing) over what draws
    /// the rows in view (`CodeInkView`, as large as what shows).
    private final class CodePaneView: UIScrollView {
        let column: CodeColumn
        private let ink: CodeInkView
        private let text: CodeTextView
        private var shown: (from: CGFloat, to: CGFloat) = (0, 0)
        var open: ((Int) -> Void)?

        init(_ column: CodeColumn) {
            self.column = column
            ink = CodeInkView(column)
            text = CodeTextView(column)
            super.init(frame: .zero)
            showsHorizontalScrollIndicator = false
            showsVerticalScrollIndicator = false
            scrollsToTop = false
            alwaysBounceHorizontal = false
            contentInsetAdjustmentBehavior = .never
            addSubview(ink)
            addSubview(text)
            let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
            tap.delegate = self
            text.addGestureRecognizer(tap)
        }

        required init?(coder: NSCoder) { fatalError("not from a coder") }

        func show(from top: CGFloat, to bottom: CGFloat) {
            shown = (top, bottom)
            setNeedsLayout()
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            let size = CGSize(width: max(column.width, bounds.width), height: column.height)
            if contentSize != size { contentSize = size }
            if text.frame.size != size { text.frame = CGRect(origin: .zero, size: size) }
            let window = CGRect(x: bounds.minX, y: shown.from, width: bounds.width, height: shown.to - shown.from)
            if ink.frame != window {
                ink.frame = window
                ink.setNeedsDisplay()
            }
            // A line wider than the ones measured came into view.
            ink.drew = { [weak self] in
                guard let self, self.column.width > self.contentSize.width else { return }
                self.setNeedsLayout()
            }
        }

        @objc private func tapped(_ tap: UITapGestureRecognizer) {
            if let fold = column.fold(at: tap.location(in: text).y) { open?(fold) }
        }

        override func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard recognizer is UITapGestureRecognizer, recognizer.view === text else {
                return super.gestureRecognizerShouldBegin(recognizer)
            }
            return open != nil && column.fold(at: recognizer.location(in: text).y) != nil
        }
    }

    extension CodePaneView: UIGestureRecognizerDelegate {}

    /// Draws the part of a column under its frame.
    private final class CodeInkView: UIView {
        private let column: CodeColumn
        var drew: () -> Void = {}

        init(_ column: CodeColumn) {
            self.column = column
            super.init(frame: .zero)
            isOpaque = false
            isUserInteractionEnabled = false
            contentMode = .redraw
        }

        required init?(coder: NSCoder) { fatalError("not from a coder") }

        override func draw(_ rect: CGRect) {
            guard let context = UIGraphicsGetCurrentContext() else { return }
            column.draw(in: context, area: bounds, origin: CGPoint(x: -frame.minX, y: -frame.minY))
            DispatchQueue.main.async { [drew] in drew() }
        }
    }

    private final class CodeTextPosition: UITextPosition {
        let index: Int
        init(_ index: Int) { self.index = index }
    }

    private final class CodeTextRange: UITextRange {
        let range: NSRange
        init(_ range: NSRange) { self.range = range }
        override var start: UITextPosition { CodeTextPosition(range.location) }
        override var end: UITextPosition { CodeTextPosition(NSMaxRange(range)) }
        override var isEmpty: Bool { range.length == 0 }
    }

    private final class CodeSelectionRect: UITextSelectionRect {
        private let box: CGRect
        private let ends: (start: Bool, end: Bool)
        init(_ box: CGRect, start: Bool, end: Bool) {
            self.box = box
            ends = (start, end)
        }
        override var rect: CGRect { box }
        override var writingDirection: NSWritingDirection { .leftToRight }
        override var containsStart: Bool { ends.start }
        override var containsEnd: Bool { ends.end }
        override var isVertical: Bool { false }
    }

    /// A column's text for the system's selection (its handles, loupe, and menu) and VoiceOver. Read-only.
    private final class CodeTextView: UIView, @MainActor UITextInput, @MainActor UIAccessibilityReadingContent {
        private let column: CodeColumn
        private var selected = NSRange(location: 0, length: 0)
        weak var inputDelegate: (any UITextInputDelegate)?
        lazy var tokenizer: any UITextInputTokenizer = UITextInputStringTokenizer(textInput: self)
        var markedTextStyle: [NSAttributedString.Key: Any]?

        init(_ column: CodeColumn) {
            self.column = column
            super.init(frame: .zero)
            backgroundColor = .clear
            let interaction = UITextInteraction(for: .nonEditable)
            interaction.textInput = self
            addInteraction(interaction)
            isAccessibilityElement = true
            accessibilityTraits = .staticText
            accessibilityLabel = "Code"
        }

        required init?(coder: NSCoder) { fatalError("not from a coder") }

        override var canBecomeFirstResponder: Bool { true }

        /// Nothing can be typed: no on-screen keyboard.
        private let noKeyboard = UIView()
        override var inputView: UIView? { noKeyboard }

        override func resignFirstResponder() -> Bool {
            guard super.resignFirstResponder() else { return false }
            selectedTextRange = nil
            return true
        }

        private func selection(_ range: NSRange) -> CodeSelection {
            CodeSelection(column.position(of: range.location), column.position(of: NSMaxRange(range)))
        }

        private func index(_ position: UITextPosition) -> Int { (position as? CodeTextPosition)?.index ?? 0 }
        private func range(_ range: UITextRange) -> NSRange { (range as? CodeTextRange)?.range ?? NSRange() }

        // MARK: Copying

        override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
            switch action {
            case #selector(copy(_:)): selected.length > 0
            case #selector(selectAll(_:)): selected.length < column.length
            default: false
            }
        }

        override func copy(_ sender: Any?) {
            guard selected.length > 0 else { return }
            UIPasteboard.general.string = selection(selected).text(in: column.rows)
        }

        override func selectAll(_ sender: Any?) {
            selectedTextRange = CodeTextRange(NSRange(location: 0, length: column.length))
        }

        // MARK: UITextInput

        var hasText: Bool { column.length > 0 }
        func insertText(_ text: String) {}
        func deleteBackward() {}
        func replace(_ range: UITextRange, withText text: String) {}
        var markedTextRange: UITextRange? { nil }
        func setMarkedText(_ markedText: String?, selectedRange: NSRange) {}
        func unmarkText() {}
        func baseWritingDirection(
            for position: UITextPosition, in direction: UITextStorageDirection
        ) -> NSWritingDirection { .leftToRight }
        func setBaseWritingDirection(_ writingDirection: NSWritingDirection, for range: UITextRange) {}

        func text(in range: UITextRange) -> String? { column.string(in: selection(self.range(range))) }

        var selectedTextRange: UITextRange? {
            get { CodeTextRange(selected) }
            set {
                inputDelegate?.selectionWillChange(self)
                selected = newValue.map(range) ?? NSRange(location: selected.location, length: 0)
                inputDelegate?.selectionDidChange(self)
            }
        }

        var beginningOfDocument: UITextPosition { CodeTextPosition(0) }
        var endOfDocument: UITextPosition { CodeTextPosition(column.length) }

        func textRange(from: UITextPosition, to: UITextPosition) -> UITextRange? {
            let (a, b) = (index(from), index(to))
            return CodeTextRange(NSRange(location: min(a, b), length: abs(b - a)))
        }

        func position(from position: UITextPosition, offset: Int) -> UITextPosition? {
            let index = index(position) + offset
            return (0...column.length).contains(index) ? CodeTextPosition(index) : nil
        }

        func position(
            from position: UITextPosition, in direction: UITextLayoutDirection, offset: Int
        ) -> UITextPosition? {
            switch direction {
            case .left: return self.position(from: position, offset: -offset)
            case .right: return self.position(from: position, offset: offset)
            case .up, .down:
                let from = column.position(of: index(position))
                let row = from.row + (direction == .up ? -offset : offset)
                guard column.rows.indices.contains(row) else { return nil }
                let box = column.caret(at: from)
                let there = column.position(at: CGPoint(x: box.minX, y: column.map.top(of: row) + 1))
                return CodeTextPosition(column.index(of: there))
            @unknown default: return nil
            }
        }

        func compare(_ position: UITextPosition, to other: UITextPosition) -> ComparisonResult {
            let (a, b) = (index(position), index(other))
            return a < b ? .orderedAscending : a > b ? .orderedDescending : .orderedSame
        }

        func offset(from: UITextPosition, to: UITextPosition) -> Int { index(to) - index(from) }

        func position(within range: UITextRange, farthestIn direction: UITextLayoutDirection) -> UITextPosition? {
            direction == .left || direction == .up ? range.start : range.end
        }

        func characterRange(
            byExtending position: UITextPosition, in direction: UITextLayoutDirection
        ) -> UITextRange? {
            self.position(from: position, in: direction, offset: 1).flatMap { textRange(from: position, to: $0) }
        }

        func firstRect(for range: UITextRange) -> CGRect {
            column.boxes(of: selection(self.range(range)), edge: bounds.width).first ?? .zero
        }

        func caretRect(for position: UITextPosition) -> CGRect {
            var box = column.caret(at: column.position(of: index(position)))
            box.size.width = 2
            return box
        }

        func selectionRects(for range: UITextRange) -> [UITextSelectionRect] {
            let boxes = column.boxes(of: selection(self.range(range)), edge: bounds.width)
            return boxes.enumerated().map {
                CodeSelectionRect($1, start: $0 == 0, end: $0 == boxes.count - 1)
            }
        }

        func closestPosition(to point: CGPoint) -> UITextPosition? {
            CodeTextPosition(column.index(of: column.position(at: point)))
        }

        func closestPosition(to point: CGPoint, within range: UITextRange) -> UITextPosition? {
            let (index, range) = (column.index(of: column.position(at: point)), self.range(range))
            return CodeTextPosition(min(max(index, range.location), NSMaxRange(range)))
        }

        func characterRange(at point: CGPoint) -> UITextRange? {
            let index = column.index(of: column.position(at: point))
            return index < column.length ? CodeTextRange(NSRange(location: index, length: 1)) : nil
        }

        // MARK: Accessibility

        override var accessibilityValue: String? {
            get { column.string(in: .all(column.rows)) }
            set {}
        }

        func accessibilityLineNumber(for point: CGPoint) -> Int { column.position(at: point).row }

        func accessibilityContent(forLineNumber line: Int) -> String? {
            guard column.rows.indices.contains(line) else { return nil }
            return column.rows[line].text ?? column.rows[line].note
        }

        func accessibilityFrame(forLineNumber line: Int) -> CGRect {
            guard column.rows.indices.contains(line) else { return .zero }
            let map = column.map
            let box = CGRect(
                x: 0, y: map.top(of: line), width: bounds.width, height: map.top(of: line + 1) - map.top(of: line))
            return UIAccessibility.convertToScreenCoordinates(box, in: self)
        }

        func accessibilityPageContent() -> String? { accessibilityValue }
    }
#endif
