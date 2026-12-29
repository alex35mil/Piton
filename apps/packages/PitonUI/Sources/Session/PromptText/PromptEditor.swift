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
}
