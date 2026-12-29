import Foundation
import PitonKit

/// A prompt box's text view, and what the box asks of it, which it can't reach through SwiftUI. It keeps the one view
/// wherever the box is drawn, so its caret, selection, undo history, and chips go with it.
@MainActor
final class PromptEditor {
    #if os(macOS)
        /// Made once it's first asked for: SwiftUI makes an editor it throws away each time it makes the box's view.
        private(set) lazy var scroll = PromptScrollView()
        var view: PromptTextView { scroll.text }
    #else
        private(set) lazy var view = PromptTextView.make()
    #endif

    /// The text before the caret, each chip as one character (`MessageText.chip`); nil while some is selected or an
    /// input method composes.
    var beforeCaret: String? { view.beforeCaret }

    /// Puts `text` in place of `typed`, which is the text right before the caret, with a space after it unless there's one:
    /// one step to undo.
    func complete(last typed: String, with text: MessageText) { view.complete(last: typed.utf16.count, with: text) }

    /// The top and the bottom of the caret's line, from the top of what the text shows.
    var caretLine: ClosedRange<CGFloat>? { view.caretLine }

    /// Whether its text view is on screen.
    var isOnScreen: Bool { view.window != nil }

    /// Whether the text has the focus.
    var hasFocus: Bool {
        #if os(macOS)
            view.window?.firstResponder === view
        #else
            view.isFirstResponder
        #endif
    }

    /// Gives the text the focus at once, its caret where it was; false when it can't have it.
    func takeFocus() -> Bool { view.takeFocus() }

    /// The paste whose chip is closest to the caret, the one before it when two are.
    var closestPaste: Paste? { closest { _ in true }?.paste }

    /// Puts `paste`'s text in place of its chip, one step to undo; of several with that text, the one closest to the caret. The
    /// text may have changed since it was opened: without the chip, nothing happens.
    func unfold(_ paste: Paste) {
        if let chip = closest({ $0 == paste }) { view.put(MessageText(paste.text), in: chip.range) }
    }

    private func closest(_ matches: (Paste) -> Bool) -> (paste: Paste, range: NSRange)? {
        let text = view.styledText
        #if os(macOS)
            let caret = view.selectedRange().location
        #else
            let caret = view.selectedRange.location
        #endif
        var found: (paste: Paste, range: NSRange, distance: Int)?
        text.enumerateAttribute(.pitonChip, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            guard case .paste(let paste)? = value as? Reference, matches(paste) else { return }
            // Equal chips side by side are one range.
            for location in range.location..<NSMaxRange(range) {
                let distance = min(abs(location - caret), abs(location + 1 - caret))
                guard distance < found?.distance ?? .max else { continue }
                found = (paste, NSRange(location: location, length: 1), distance)
            }
        }
        return found.map { ($0.paste, $0.range) }
    }

    /// Puts `text` at the caret, or in place of what's selected.
    func insert(_ text: MessageText) { view.insert(text) }

    /// Puts `block` after the caret, or after what's selected, on lines of its own, with an empty line before it, unless it's the
    /// first, and after it: the caret is on the next.
    func insertBlock(_ block: String) {
        #if os(macOS)
            let caret = NSMaxRange(view.selectedRange())
            view.breakUndoCoalescing()
            view.setSelectedRange(NSRange(location: caret, length: 0))
        #else
            let caret = NSMaxRange(view.selectedRange)
            view.selectedRange = NSRange(location: caret, length: 0)
        #endif
        let before = (view.styledText.string as NSString).substring(to: caret)
        let gap =
            if before.isEmpty || before == "\n" || before.hasSuffix("\n\n") {
                ""
            } else if before.hasSuffix("\n") {
                "\n"
            } else {
                "\n\n"
            }
        insert(MessageText(gap + block + "\n\n"))
    }
}
