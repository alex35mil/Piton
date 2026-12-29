import Foundation

/// What a prompt box asks of its text view, which it can't reach through SwiftUI. The text view on screen puts itself
/// here.
@MainActor
final class PromptEditor {
    weak var view: PromptTextView?

    /// Gives the text the focus at once, its caret where it was; false when it can't have it.
    func takeFocus() -> Bool { view?.takeFocus() ?? false }

    /// Puts `text` at the caret, or in place of what's selected.
    func insert(_ text: String) { view?.insert([.text(text)]) }

    /// Puts `chip` at the caret, or in place of what's selected.
    func insert(_ chip: PromptChip) { view?.insert([.chip(chip)]) }

    /// The text before the caret, chips as the text they stand for; nil while some is selected or an input method composes.
    var beforeCaret: String? { view?.beforeCaret }

    /// Puts `text` in place of `typed`, which is the text right before the caret, with a space after it unless there's one:
    /// one step to undo.
    func complete(last typed: String, with text: String) { view?.complete(last: typed.utf16.count, with: text) }

    /// Whether its text view is on screen.
    var isOnScreen: Bool { view?.window != nil }

    /// Puts `block` after the caret, or after what's selected, on lines of its own, with an empty line after it: the caret is on
    /// the next.
    func insertBlock(_ block: String) {
        guard let view else { return }
        #if os(macOS)
            let caret = NSMaxRange(view.selectedRange())
            view.breakUndoCoalescing()
            view.setSelectedRange(NSRange(location: caret, length: 0))
        #else
            let caret = NSMaxRange(view.selectedRange)
            view.selectedRange = NSRange(location: caret, length: 0)
        #endif
        let before = (view.styledText.string as NSString).substring(to: caret)
        insert((before.isEmpty || before.hasSuffix("\n") ? "" : "\n") + block + "\n\n")
    }
}
