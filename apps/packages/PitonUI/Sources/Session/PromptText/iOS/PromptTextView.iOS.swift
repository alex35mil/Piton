#if os(iOS)
    import PitonKit
    import UIKit
    import UniformTypeIdentifiers

    /// The place a prompt's text view is in on a screen: once in a window, it takes the view over from the place it was in.
    /// Not as it's made: SwiftUI makes some it never shows. The focus SwiftUI gives it is the text's.
    final class PromptTextHost: UIView {
        let editor: PromptEditor
        private let tookFocus: (@MainActor () -> Void)?
        private var text: PromptTextView { editor.view }

        init(_ editor: PromptEditor, tookFocus: (@MainActor () -> Void)?) {
            self.editor = editor
            self.tookFocus = tookFocus
            super.init(frame: .zero)
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not from a nib") }

        private var holdsText: Bool { text.superview === self }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil, !holdsText else { return }
            text.keepLine()
            // In the same window it would keep the focus it had in the other place, and SwiftUI wouldn't hear that it's here now.
            _ = text.resignFirstResponder()
            addSubview(text)
            setNeedsLayout()
            giveFocus()
        }

        private func giveFocus() {
            guard let tookFocus else { return }
            guard editor.takeFocus() else { return }
            // Once SwiftUI has put it on screen.
            Task { tookFocus() }
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            if holdsText, text.frame != bounds { text.frame = bounds }
        }

        override var canBecomeFirstResponder: Bool { holdsText && text.canBecomeFirstResponder }
        override func becomeFirstResponder() -> Bool { holdsText && text.becomeFirstResponder() }
        override func resignFirstResponder() -> Bool { holdsText ? text.resignFirstResponder() : true }
    }

    /// A prompt's text on iOS: plain text and chips, laid out by TextKit 2.
    final class PromptTextView: UITextView, UITextViewDelegate, UITextDropDelegate {
        /// Made with no container, which is TextKit 2 (`TextKitView.make`).
        static func make() -> PromptTextView {
            let view = PromptTextView(frame: .zero, textContainer: nil)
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
        /// What was selected as it was last told of.
        private var selection = NSRange(location: 0, length: 0)

        private var style: PromptTextStyle?
        /// The text as the box has it: another one replaces what's here.
        private var shown = MessageText()
        private var laidOut: CGSize = .zero

        private func configure() {
            delegate = self
            textDropDelegate = self
            backgroundColor = .clear
            textContainerInset = UIEdgeInsets(top: 0, left: Self.bleed, bottom: 0, right: Self.bleed)
            textContainer.lineFragmentPadding = 0
            contentInsetAdjustmentBehavior = .never
            showsVerticalScrollIndicator = false
            // The keyboard's paste suggestion offers an image only to a text view that edits attributed text. The text stays
            // plain: every paste and drop is read here, and the commands that style it are off.
            allowsEditingTextAttributes = true
            supportsAdaptiveImageGlyph = false
            // No formatting panel, nor its button on the iPad keyboard.
            textFormattingConfiguration = nil
            pasteConfiguration = UIPasteConfiguration(acceptableTypeIdentifiers: [
                MessageText.pasteboardType, UTType.text.identifier, UTType.image.identifier,
            ])
            addGestureRecognizer(chipTap)
        }

        // MARK: What it shows

        func label(_ placeholder: String) {
            if accessibilityLabel != placeholder { accessibilityLabel = placeholder }
        }

        func show(_ text: MessageText, style: PromptTextStyle) {
            if style != self.style { restyle(style) }
            guard text != shown else { return }
            shown = text
            if markedTextRange != nil { unmarkText() }
            attributedText = text.attributed(style)
            typingAttributes = style.attributes
            undoManager?.removeAllActions()
            selectedRange = NSRange(location: textStorage.length, length: 0)
            anchor = .caret
            showCaret()
        }

        private func restyle(_ style: PromptTextStyle) {
            self.style = style
            let enabled = style.state == .enabled
            if isEditable != enabled {
                isEditable = enabled
                isSelectable = enabled
            }
            if enabled { accessibilityTraits.remove(.notEnabled) } else { accessibilityTraits.insert(.notEnabled) }
            tintColor = style.caret
            style.apply(to: textStorage)
            typingAttributes = style.attributes
        }

        // MARK: Its size and place

        var styledText: NSAttributedString { textStorage }

        override func layoutSubviews() {
            super.layoutSubviews()
            guard bounds.size != laidOut else { return }
            laidOut = bounds.size
            switch anchor {
            case .caret: showCaret()
            case .line(let character): show(lineOf: character)
            case .scrolled: break
            }
        }

        /// The place it was in can go before the next one takes it.
        override func willMove(toWindow new: UIWindow?) {
            super.willMove(toWindow: new)
            if new == nil { keepLine() }
        }

        /// Going to another place, of another size, where what the user scrolled to stays at the top.
        func keepLine() {
            switch anchor {
            case .scrolled where window != nil:
                if showsCaret {
                    anchor = .caret
                    return
                }
                guard let first = closestPosition(to: CGPoint(x: Self.bleed, y: contentOffset.y + 1)) else { return }
                anchor = .line(offset(from: beginningOfDocument, to: first))
            // A line that's kept already stays the one, however often the box goes back and forth.
            case .scrolled, .caret, .line: break
            }
        }

        private var showsCaret: Bool {
            guard let end = selectedTextRange?.end else { return false }
            let caret = caretRect(for: end)
            return caret.midY >= bounds.minY && caret.midY <= bounds.maxY
        }

        var caretLine: ClosedRange<CGFloat>? {
            guard let end = selectedTextRange?.end else { return nil }
            let caret = caretRect(for: end)
            guard !caret.isNull, !caret.isInfinite else { return nil }
            return caret.minY - contentOffset.y...caret.maxY - contentOffset.y
        }

        private func show(lineOf character: Int) {
            guard bounds.height > 0, let start = position(from: beginningOfDocument, offset: character) else { return }
            if let manager = textLayoutManager { manager.ensureLayout(for: manager.documentRange) }
            let line = caretRect(for: start)
            guard !line.isNull, !line.isInfinite else { return }
            let furthest = max(contentSize.height - bounds.height, 0)
            setContentOffset(CGPoint(x: 0, y: min(max(line.minY, 0), furthest)), animated: false)
        }

        private func showCaret() {
            guard bounds.height > 0 else { return }
            if let manager = textLayoutManager { manager.ensureLayout(for: manager.documentRange) }
            // Scrolled to a caret while the box was still short, a text that fits now shows from its top.
            guard let end = selectedTextRange?.end, contentSize.height > bounds.height + 0.5 else {
                if contentOffset != .zero { setContentOffset(.zero, animated: false) }
                return
            }
            let caret = caretRect(for: end)
            guard !caret.isNull, !caret.isInfinite else { return }
            let furthest = contentSize.height - bounds.height
            var top = contentOffset.y
            if caret.maxY > top + bounds.height { top = caret.maxY - bounds.height }
            if caret.minY < top { top = caret.minY }
            top = min(max(top, 0), furthest)
            if top != contentOffset.y { setContentOffset(CGPoint(x: 0, y: top), animated: false) }
        }

        func scrollViewWillBeginDragging(_ scrollView: UIScrollView) { anchor = .scrolled }

        // MARK: Changes

        /// Without this a view that takes no input still takes the focus.
        override var canBecomeFirstResponder: Bool { isEditable }

        func takeFocus() -> Bool { becomeFirstResponder() }

        /// UIKit lays views of its own over the lines of the text, and a tap that lands on one never gives the text the focus: only
        /// one past its last line did. They do nothing with a touch, so it's the text's. One that does something with it (a
        /// control, a view with gestures) keeps it.
        override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
            guard let hit = super.hitTest(point, with: event) else { return nil }
            var next: UIView? = hit
            while let view = next, view !== self {
                if view is UIControl || view.gestureRecognizers?.isEmpty == false || !view.interactions.isEmpty {
                    return hit
                }
                next = view.superview
            }
            return self
        }

        func insert(_ text: MessageText) {
            guard isEditable else { return }
            let hasChips = text.parts.contains { part in
                switch part {
                case .text: false
                case .reference: true
                }
            }
            // Plain text as typed: undone with the system's own steps.
            guard hasChips else { return insertText(text.plain) }
            if markedTextRange != nil { unmarkText() }
            put(text, in: selectedRange)
        }

        var beforeCaret: String? {
            guard selectedRange.length == 0, markedTextRange == nil else { return nil }
            return (textStorage.string as NSString).substring(to: selectedRange.location)
        }

        func complete(last length: Int, with text: MessageText) {
            let caret = selectedRange.location
            guard length <= caret else { return }
            put(text.completing(textStorage, at: caret), in: NSRange(location: caret - length, length: length))
        }

        /// Puts `text` in place of `range`, the caret after it.
        func put(_ text: MessageText, in range: NSRange) {
            guard isEditable, let style else { return }
            let text = text.attributed(style)
            replace(range, with: text, selecting: NSRange(location: range.location + text.length, length: 0))
        }

        /// Puts `text` in place of `range`, undone as one step.
        private func replace(_ range: NSRange, with text: NSAttributedString, selecting selection: NSRange) {
            let old = textStorage.attributedSubstring(from: range)
            let selected = selectedRange
            undoManager?.registerUndo(withTarget: self) { view in
                MainActor.assumeIsolated {
                    view.replace(
                        NSRange(location: range.location, length: text.length), with: old, selecting: selected)
                }
            }
            textStorage.replaceCharacters(in: range, with: text)
            selectedRange = selection
            textViewDidChange(self)
        }

        func textViewDidChange(_ textView: UITextView) {
            // Text being composed is the input method's to style.
            if markedTextRange == nil { style?.clean(textStorage) }
            shown = MessageText(of: textStorage)
            anchor = .caret
            changed(shown)
            actions?.caret(.typed)
            showCaret()
        }

        /// What's typed beside a chip is plain text, not more of the chip. A line that was kept is let go as the caret moves.
        func textViewDidChangeSelection(_ textView: UITextView) {
            // It's told of the same selection too, as the view takes the focus.
            if case .line = anchor, selectedRange != selection { anchor = .scrolled }
            selection = selectedRange
            if let style, markedTextRange == nil { typingAttributes = style.attributes }
            actions?.caret(.moved)
        }

        // MARK: A tap on a chip

        /// Opens what the chip points at. It begins only there, so every other tap is the text's.
        private lazy var chipTap = UITapGestureRecognizer(target: self, action: #selector(tapChip))

        private func chip(at point: CGPoint) -> Reference? {
            guard let position = closestPosition(to: point) else { return nil }
            let index = offset(from: beginningOfDocument, to: position)
            for candidate in [index, index - 1] where candidate >= 0 && candidate < textStorage.length {
                guard
                    let reference = textStorage.attribute(.pitonChip, at: candidate, effectiveRange: nil) as? Reference,
                    let start = self.position(from: beginningOfDocument, offset: candidate),
                    let end = self.position(from: start, offset: 1), let range = textRange(from: start, to: end),
                    firstRect(for: range).contains(point)
                else { continue }
                return reference
            }
            return nil
        }

        override func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard recognizer === chipTap else { return super.gestureRecognizerShouldBegin(recognizer) }
            return chip(at: recognizer.location(in: self)).map { actions?.references.canOpen($0) ?? false } ?? false
        }

        @objc private func tapChip() {
            if let reference = chip(at: chipTap.location(in: self)) { actions?.references.open(reference) }
        }

        // MARK: Keys

        /// Return and Tab on a hardware keyboard, unless an input method is composing with them. The on-screen keyboard's
        /// Return is typed text: it breaks the line.
        override var keyCommands: [UIKeyCommand]? {
            guard markedTextRange == nil else { return nil }
            return [
                command("\r", [], #selector(pressReturn)), command("\t", [], #selector(pressTab)),
                command("\t", .shift, #selector(pressBacktab)),
            ]
        }

        private func command(_ input: String, _ modifiers: UIKeyModifierFlags, _ action: Selector) -> UIKeyCommand {
            let command = UIKeyCommand(input: input, modifierFlags: modifiers, action: action)
            command.wantsPriorityOverSystemBehavior = true
            return command
        }

        @objc private func pressReturn() {
            if actions?.press(KeyChord(.return)) != true { actions?.submit() }
        }

        @objc private func pressTab() { _ = actions?.press(KeyChord(.tab)) }
        @objc private func pressBacktab() { _ = actions?.press(KeyChord(.tab, [.shift])) }

        // MARK: Copy, paste, and drops

        override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
            switch action {
            case #selector(paste(_:)):
                // What it holds, not its content: nothing asks the user.
                isEditable && (UIPasteboard.general.hasStrings || UIPasteboard.general.hasImages)
            case #selector(toggleBoldface(_:)), #selector(toggleItalics(_:)), #selector(toggleUnderline(_:)):
                false
            default: super.canPerformAction(action, withSender: sender)
            }
        }

        override func copy(_ sender: Any?) {
            guard selectedRange.length > 0 else { return }
            let copied = MessageText(of: textStorage, in: selectedRange)
            var item: [String: Any] = [UTType.utf8PlainText.identifier: copied.plain]
            item[MessageText.pasteboardType] = copied.encoded
            UIPasteboard.general.items = [item]
        }

        override func cut(_ sender: Any?) {
            guard isEditable, let range = selectedTextRange, !range.isEmpty else { return }
            copy(sender)
            replace(range, withText: "")
        }

        override func paste(_ sender: Any?) { paste(itemProviders: UIPasteboard.general.itemProviders) }

        override func canPaste(_ itemProviders: [NSItemProvider]) -> Bool {
            isEditable && itemProviders.contains { PastedItem($0) != nil }
        }

        /// Every paste (the edit menu's, ⌘V, the keyboard's suggestion) and drop: a copy from a prompt box keeps its chips, any
        /// other text comes plain, a long one as a chip, and images are the box's when nothing else in it was text.
        override func paste(itemProviders: [NSItemProvider]) {
            guard isEditable else { return }
            let items = itemProviders.compactMap(PastedItem.init)
            Task {
                var parts: [MessageText.Part] = []
                var images: [(mimeType: String, data: Data)] = []
                for item in items {
                    switch await item.read() {
                    case .message(let found)?: parts += found.parts
                    case .image(let found)?: images.append(found)
                    case nil: break
                    }
                }
                guard isEditable else { return }
                if !parts.isEmpty {
                    insert(MessageText(parts))
                } else if !images.isEmpty {
                    actions?.attach(images)
                }
            }
        }

        func textDroppableView(
            _ textDroppableView: UIView & UITextDroppable, proposalForDrop drop: UITextDropRequest
        ) -> UITextDropProposal {
            // Text moved inside the box is the system's to move.
            guard isEditable, !drop.isSameView else { return drop.suggestedProposal }
            let proposal = UITextDropProposal(operation: .copy)
            proposal.dropPerformer = .delegate
            return proposal
        }

        func textDroppableView(
            _ textDroppableView: UIView & UITextDroppable, willPerformDrop drop: UITextDropRequest
        ) {
            guard !drop.isSameView else { return }
            selectedTextRange = textRange(from: drop.dropPosition, to: drop.dropPosition)
            paste(itemProviders: drop.dropSession.items.map(\.itemProvider))
        }
    }

    /// One item of a paste or a drop, by what's taken from it.
    @MainActor
    private enum PastedItem {
        case message(NSItemProvider)
        case text(NSItemProvider)
        case image(NSItemProvider)

        enum Content {
            case message(MessageText)
            case image((mimeType: String, data: Data))
        }

        /// An item that's both text and an image is text.
        init?(_ provider: NSItemProvider) {
            if provider.hasItemConformingToTypeIdentifier(MessageText.pasteboardType) {
                self = .message(provider)
            } else if provider.canLoadObject(ofClass: String.self) {
                self = .text(provider)
            } else if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
                self = .image(provider)
            } else {
                return nil
            }
        }

        /// Nil when it can't be loaded.
        func read() async -> Content? {
            switch self {
            case .message(let provider):
                return MessageText(copied: await Self.data(provider, MessageText.pasteboardType)).map(Content.message)
            case .text(let provider):
                let text: String? = await withCheckedContinuation { done in
                    _ = provider.loadObject(ofClass: String.self) { text, _ in done.resume(returning: text) }
                }
                return text.map { .message(MessageText(pasted: $0)) }
            case .image(let provider):
                return await Self.data(provider, UTType.image.identifier)
                    .flatMap { AttachableImages.taken($0, type: nil) }.map(Content.image)
            }
        }

        private static func data(_ provider: NSItemProvider, _ type: String) async -> Data? {
            await withCheckedContinuation { done in
                _ = provider.loadDataRepresentation(forTypeIdentifier: type) { data, _ in done.resume(returning: data) }
            }
        }
    }
#endif
