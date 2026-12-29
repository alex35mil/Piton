#if os(macOS)
    import AppKit
    import PitonKit

    /// The scroll view a prompt's text is in: it scrolls a text longer than the box, and leaves a scroll over one that fits
    /// to what's behind the box.
    final class PromptScrollView: NSScrollView {
        let text = PromptTextView.make()
        private var laidOut: CGSize = .zero

        init() {
            super.init(frame: .zero)
            drawsBackground = false
            borderType = .noBorder
            // The text ends at the box's last line: no scroll bar beside it.
            hasVerticalScroller = false
            hasHorizontalScroller = false
            horizontalScrollElasticity = .none
            // At its edge too the scroll is the text's, not the conversation's.
            verticalScrollElasticity = .allowed
            automaticallyAdjustsContentInsets = false
            focusRingType = .none
            documentView = text
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not from a nib") }

        override func layout() {
            super.layout()
            guard contentSize != laidOut else { return }
            laidOut = contentSize
            text.setFrameSize(CGSize(width: contentSize.width, height: text.frame.height))
            text.sizeChanged()
        }

        override func scrollWheel(with event: NSEvent) {
            guard text.frame.height > contentSize.height + 0.5 else {
                nextResponder?.scrollWheel(with: event)
                return
            }
            text.followsCaret = false
            super.scrollWheel(with: event)
        }
    }

    /// A prompt's text on the Mac: plain text and chips, laid out by TextKit 2.
    final class PromptTextView: NSTextView {
        static func make() -> PromptTextView {
            let view = PromptTextView(usingTextLayoutManager: true)
            view.configure()
            return view
        }

        /// Room on each side of the text inside the view, for the caret before its first character: the view reaches that
        /// much past the text (`PromptText`).
        static let bleed: CGFloat = 3

        var actions: PromptTextActions?
        /// The user changed the text.
        var changed: (String) -> Void = { _ in }
        /// Whether the caret is brought back into view as the box grows, shrinks, or wraps its text anew: since the text
        /// last changed, until the user scrolls.
        var followsCaret = true

        private var style: PromptTextStyle?
        /// The text as the box has it: another one replaces what's here.
        private var shown = ""
        /// Its own: the window's would undo in it what was done elsewhere, and keep changes to a text that's gone.
        private let undoing = UndoManager()

        private func configure() {
            drawsBackground = false
            focusRingType = .none
            // Chips are attributes; everything else is kept plain (`readSelection`, `PromptTextStyle.clean`).
            isRichText = true
            importsGraphics = false
            usesFontPanel = false
            usesRuler = false
            usesFindBar = false
            allowsUndo = true
            // A prompt's quotes and dashes mean what was typed.
            isAutomaticQuoteSubstitutionEnabled = false
            isAutomaticDashSubstitutionEnabled = false
            writingToolsBehavior = .limited
            isVerticallyResizable = true
            isHorizontallyResizable = false
            autoresizingMask = [.width]
            minSize = .zero
            maxSize = CGSize(width: CGFloat.greatestFiniteMagnitude, height: .greatestFiniteMagnitude)
            textContainerInset = CGSize(width: Self.bleed, height: 0)
            textContainer?.lineFragmentPadding = 0
            textContainer?.widthTracksTextView = true
            // Undoing changes the text without `didChangeText`.
            for name in [Notification.Name.NSUndoManagerDidUndoChange, .NSUndoManagerDidRedoChange] {
                NotificationCenter.default.addObserver(self, selector: #selector(undid), name: name, object: undoing)
            }
        }

        @objc private func undid() { textChanged() }

        override var undoManager: UndoManager? { undoing }

        // MARK: What it shows

        func label(_ placeholder: String) {
            if accessibilityLabel() != placeholder { setAccessibilityLabel(placeholder) }
        }

        func show(_ text: String, style: PromptTextStyle) {
            if style != self.style { restyle(style) }
            guard text != shown else { return }
            shown = text
            if hasMarkedText() {
                inputContext?.discardMarkedText()
                unmarkText()
            }
            textStorage?.setAttributedString(PromptRun.attributed([.text(text)], style: style))
            undoing.removeAllActions()
            setSelectedRange(NSRange(location: textStorage?.length ?? 0, length: 0))
            followsCaret = true
            showCaret()
        }

        private func restyle(_ style: PromptTextStyle) {
            self.style = style
            let enabled = style.state == .enabled
            isEditable = enabled
            isSelectable = enabled
            setAccessibilityEnabled(enabled)
            insertionPointColor = style.caret
            selectedTextAttributes = [.backgroundColor: style.caret.withAlphaComponent(0.3)]
            font = style.font
            if let textStorage { style.apply(to: textStorage) }
            typingAttributes = style.attributes
        }

        // MARK: Its size and place

        var styledText: NSAttributedString { textStorage ?? NSAttributedString() }

        func sizeChanged() { if followsCaret { showCaret() } }

        private func showCaret() {
            // TextKit 2 guesses the place of what it hasn't laid out.
            if let manager = textLayoutManager { manager.ensureLayout(for: manager.documentRange) }
            scrollRangeToVisible(selectedRange())
        }

        // MARK: Changes

        func takeFocus() -> Bool {
            // A window says it's done for a view that refuses too.
            guard acceptsFirstResponder, let window else { return false }
            return window.makeFirstResponder(self)
        }

        func insert(_ runs: [PromptRun]) {
            guard isEditable, let style else { return }
            insertText(PromptRun.attributed(runs, style: style), replacementRange: selectedRange())
        }

        var beforeCaret: String? {
            let selection = selectedRange()
            guard let textStorage, selection.length == 0, !hasMarkedText() else { return nil }
            return PromptRun.plain(
                PromptRun.runs(of: textStorage, in: NSRange(location: 0, length: selection.location)))
        }

        func complete(last length: Int, with text: String) {
            let caret = selectedRange().location
            guard isEditable, let style, let textStorage, length <= caret else { return }
            let text = PromptRun.completion(text, before: textStorage, at: caret)
            // Its own step: what was typed comes back, and what's typed next isn't undone with it.
            breakUndoCoalescing()
            insertText(
                PromptRun.attributed([.text(text)], style: style),
                replacementRange: NSRange(location: caret - length, length: length))
            breakUndoCoalescing()
        }

        override func didChangeText() {
            // Text being composed is the input method's to style.
            if !hasMarkedText(), let textStorage { style?.clean(textStorage) }
            super.didChangeText()
            textChanged()
        }

        private func textChanged() {
            followsCaret = true
            guard let textStorage else { return }
            shown = PromptRun.plain(
                PromptRun.runs(of: textStorage, in: NSRange(location: 0, length: textStorage.length)))
            changed(shown)
            actions?.caret(.typed)
            showCaret()
        }

        /// What's typed beside a chip is plain text, not more of the chip.
        override func setSelectedRanges(
            _ ranges: [NSValue], affinity: NSSelectionAffinity, stillSelecting: Bool
        ) {
            super.setSelectedRanges(ranges, affinity: affinity, stillSelecting: stillSelecting)
            if let style { typingAttributes = style.attributes }
            if !stillSelecting { actions?.caret(.moved) }
        }

        // MARK: Keys the keymap left

        override func insertNewline(_ sender: Any?) { actions?.submit() }
        override func insertTab(_ sender: Any?) { window?.selectNextKeyView(sender) }
        override func insertBacktab(_ sender: Any?) { window?.selectPreviousKeyView(sender) }
        /// Not the list of completions a text view opens.
        override func cancelOperation(_ sender: Any?) { nextResponder?.doCommand(by: #selector(cancelOperation(_:))) }

        // MARK: Copy, paste, and drops

        private static let runsType = NSPasteboard.PasteboardType(PromptRun.pasteboardType)

        override var writablePasteboardTypes: [NSPasteboard.PasteboardType] { [Self.runsType, .string] }

        override func writeSelection(to pboard: NSPasteboard, types: [NSPasteboard.PasteboardType]) -> Bool {
            guard let textStorage, selectedRange().length > 0 else { return false }
            let runs = PromptRun.runs(of: textStorage, in: selectedRange())
            pboard.declareTypes([Self.runsType, .string], owner: nil)
            if let data = PromptRun.encoded(runs) { pboard.setData(data, forType: Self.runsType) }
            return pboard.setString(PromptRun.plain(runs), forType: .string)
        }

        override var readablePasteboardTypes: [NSPasteboard.PasteboardType] {
            [Self.runsType, .fileURL, .string, .png, .tiff]
        }

        /// A paste or a drop: images are the box's, a copy from a prompt box keeps its chips, and any other text comes plain.
        override func readSelection(from pboard: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
            guard isEditable else { return false }
            let images = AttachableImages.read(pboard)
            if !images.isEmpty {
                actions?.attach(images)
                return true
            }
            if let runs = PromptRun.decoded(pboard.data(forType: Self.runsType)) {
                insert(runs)
                return true
            }
            return super.readSelection(from: pboard, type: .string)
        }
    }
#endif
