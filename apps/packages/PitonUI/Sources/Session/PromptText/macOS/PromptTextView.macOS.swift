#if os(macOS)
    import AppKit
    import PitonKit

    /// The place a prompt's text view is in on a screen: once in a window, it takes the view over from the place it was in.
    /// Not as it's made: SwiftUI makes some it never shows.
    final class PromptTextHost: NSView {
        let editor: PromptEditor
        private let tookFocus: (@MainActor () -> Void)?
        private var scroll: PromptScrollView { editor.scroll }

        init(_ editor: PromptEditor, tookFocus: (@MainActor () -> Void)?) {
            self.editor = editor
            self.tookFocus = tookFocus
            super.init(frame: .zero)
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not from a nib") }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            guard window != nil, scroll.superview !== self else { return }
            scroll.text.keepLine()
            addSubview(scroll)
            needsLayout = true
            giveFocus()
        }

        private func giveFocus() {
            guard let tookFocus else { return }
            guard editor.takeFocus() else { return }
            // Once SwiftUI has put it on screen.
            Task { tookFocus() }
        }

        override func layout() {
            super.layout()
            if scroll.superview === self, scroll.frame != bounds { scroll.frame = bounds }
        }
    }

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
            // At least as tall as its room, so a press under a short text is the text's too.
            text.minSize = CGSize(width: 0, height: contentSize.height)
            text.setFrameSize(CGSize(width: contentSize.width, height: text.frame.height))
            text.sizeToFit()
            text.sizeChanged()
        }

        override func scrollWheel(with event: NSEvent) {
            guard text.frame.height > contentSize.height + 0.5 else {
                nextResponder?.scrollWheel(with: event)
                return
            }
            text.scrolled()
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
        var changed: (MessageText) -> Void = { _ in }
        private var anchor = PromptTextAnchor.caret

        private var style: PromptTextStyle?
        /// The text as the box has it: another one replaces what's here.
        private var shown = MessageText()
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
            // With `.limited`, macOS puts a button of its own beside the box.
            writingToolsBehavior = .none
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

        func show(_ text: MessageText, style: PromptTextStyle) {
            if style != self.style { restyle(style) }
            guard text != shown else { return }
            shown = text
            if hasMarkedText() {
                inputContext?.discardMarkedText()
                unmarkText()
            }
            textStorage?.setAttributedString(text.attributed(style))
            undoing.removeAllActions()
            setSelectedRange(NSRange(location: textStorage?.length ?? 0, length: 0))
            anchor = .caret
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

        /// The user scrolled.
        func scrolled() { anchor = .scrolled }

        /// The place it was in can go before the next one takes it.
        override func viewWillMove(toWindow new: NSWindow?) {
            super.viewWillMove(toWindow: new)
            if new == nil { keepLine() }
        }

        /// Going to another place, of another size, where what the user scrolled to stays at the top.
        func keepLine() {
            switch anchor {
            case .scrolled where window != nil:
                anchor =
                    showsCaret
                    ? .caret : .line(characterIndexForInsertion(at: CGPoint(x: Self.bleed, y: visibleRect.minY + 1)))
            // A line that's kept already stays the one, however often the box goes back and forth.
            case .scrolled, .caret, .line: break
            }
        }

        func sizeChanged() {
            switch anchor {
            case .caret: showCaret()
            case .line(let character): show(lineOf: character)
            case .scrolled: break
            }
        }

        private func show(lineOf character: Int) {
            guard let clip = enclosingScrollView?.contentView, let line = place(of: character) else { return }
            let furthest = max(frame.height - clip.bounds.height, 0)
            scroll(CGPoint(x: 0, y: min(line.minY, furthest)))
        }

        private var showsCaret: Bool {
            guard let caret = place(of: NSMaxRange(selectedRange())) else { return false }
            return caret.midY >= visibleRect.minY && caret.midY <= visibleRect.maxY
        }

        var caretLine: ClosedRange<CGFloat>? {
            place(of: NSMaxRange(selectedRange())).map {
                $0.minY - visibleRect.minY...$0.maxY - visibleRect.minY
            }
        }

        /// Where the line `character` is in goes, as tall as it.
        private func place(of character: Int) -> CGRect? {
            guard let manager = textLayoutManager,
                let start = manager.location(manager.documentRange.location, offsetBy: character)
            else { return nil }
            manager.ensureLayout(for: manager.documentRange)
            var line: CGRect?
            manager.enumerateTextSegments(in: NSTextRange(location: start), type: .standard) { _, frame, _, _ in
                line = frame
                return false
            }
            return line
        }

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

        func insert(_ text: MessageText) {
            guard isEditable, let style else { return }
            insertText(text.attributed(style), replacementRange: selectedRange())
        }

        var beforeCaret: String? {
            let selection = selectedRange()
            guard let textStorage, selection.length == 0, !hasMarkedText() else { return nil }
            return (textStorage.string as NSString).substring(to: selection.location)
        }

        func complete(last length: Int, with text: MessageText) {
            let caret = selectedRange().location
            guard let textStorage, length <= caret else { return }
            put(text.completing(textStorage, at: caret), in: NSRange(location: caret - length, length: length))
        }

        /// Puts `text` in place of `range`, the caret after it.
        func put(_ text: MessageText, in range: NSRange) {
            guard isEditable, let style else { return }
            // Its own step: what was there comes back, and what's typed next isn't undone with it.
            breakUndoCoalescing()
            insertText(text.attributed(style), replacementRange: range)
            breakUndoCoalescing()
        }

        override func didChangeText() {
            // Text being composed is the input method's to style.
            if !hasMarkedText(), let textStorage { style?.clean(textStorage) }
            super.didChangeText()
            textChanged()
        }

        private func textChanged() {
            anchor = .caret
            guard let textStorage else { return }
            shown = MessageText(of: textStorage)
            changed(shown)
            actions?.caret(.typed)
            showCaret()
        }

        /// What's typed beside a chip is plain text, not more of the chip. A line that was kept is let go as the caret moves.
        override func setSelectedRanges(
            _ ranges: [NSValue], affinity: NSSelectionAffinity, stillSelecting: Bool
        ) {
            if case .line = anchor, ranges != selectedRanges { anchor = .scrolled }
            super.setSelectedRanges(ranges, affinity: affinity, stillSelecting: stillSelecting)
            if let style { typingAttributes = style.attributes }
            if !stillSelecting { actions?.caret(.moved) }
        }

        // MARK: The pointer over a chip

        private func chip(under event: NSEvent) -> HitReference? {
            reference(under: event) { index, storage in
                storage.attribute(.pitonChip, at: index, effectiveRange: nil) as? Reference
            }
        }

        override func mouseDown(with event: NSEvent) {
            tooltip.clicked()
            press(chip(under: event), event, offer: actions?.references) {
                super.mouseDown(with: event)
                return NSApp.currentEvent
            }
        }

        private let tooltip = ReferenceTooltip()

        override func mouseMoved(with event: NSEvent) {
            super.mouseMoved(with: event)
            let chip = chip(under: event)
            if let chip, actions?.references.canOpen(chip.reference) == true { NSCursor.pointingHand.set() }
            tooltip.hover(chip, in: self, offer: actions?.references)
        }

        // MARK: Keys the keymap left

        override func insertNewline(_ sender: Any?) { actions?.submit() }
        override func insertTab(_ sender: Any?) { window?.selectNextKeyView(sender) }
        override func insertBacktab(_ sender: Any?) { window?.selectPreviousKeyView(sender) }
        /// Not the list of completions a text view opens.
        override func cancelOperation(_ sender: Any?) { nextResponder?.doCommand(by: #selector(cancelOperation(_:))) }

        // MARK: Copy, paste, and drops

        private static let runsType = NSPasteboard.PasteboardType(MessageText.pasteboardType)

        override var writablePasteboardTypes: [NSPasteboard.PasteboardType] { [Self.runsType, .string] }

        override func writeSelection(to pboard: NSPasteboard, types: [NSPasteboard.PasteboardType]) -> Bool {
            guard let textStorage, selectedRange().length > 0 else { return false }
            let copied = MessageText(of: textStorage, in: selectedRange())
            pboard.declareTypes([Self.runsType, .string], owner: nil)
            if let data = copied.encoded { pboard.setData(data, forType: Self.runsType) }
            return pboard.setString(copied.plain, forType: .string)
        }

        override var readablePasteboardTypes: [NSPasteboard.PasteboardType] {
            [Self.runsType, .fileURL, .string, .png, .tiff]
        }

        /// A paste or a drop: images are the box's, a copy from a prompt box keeps its chips, and any other text comes plain,
        /// a long one as a chip.
        override func readSelection(from pboard: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
            guard isEditable else { return false }
            let images = AttachableImages.read(pboard)
            if !images.isEmpty {
                actions?.attach(images)
                return true
            }
            if let copied = MessageText(copied: pboard.data(forType: Self.runsType)) {
                insert(copied)
                return true
            }
            if let text = pboard.string(forType: .string), Paste(long: text) != nil {
                put(MessageText(pasted: text), in: selectedRange())
                return true
            }
            return super.readSelection(from: pboard, type: .string)
        }
    }
#endif
