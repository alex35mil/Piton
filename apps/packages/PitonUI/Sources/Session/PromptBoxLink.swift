import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#endif

/// A prompt box as its window reaches it for what comes from elsewhere. Each box on screen registers its own with the window's
/// `ActionHandler`, which picks one:
///
/// - a quote of a conversation's text (`ActionHandler.quoteBox`);
/// - on the Mac, what's typed while nothing that's typed in has the focus (`KeymapContext.Typing`): text selected in the
///   conversation, a widget, the window itself. The box takes the focus as the key arrives, and the key goes on to it as any
///   other (an input method, a dead key, and Paste with images included).
@MainActor
final class PromptBoxLink {
    /// The modal its box is inside (the floating panel's), or none: the window's own.
    var modal: UUID?
    /// Whether the box takes input.
    var enabled = false
    /// The box's text.
    weak var editor: PromptEditor?

    /// Whether the box is on screen and takes a quote.
    var takesQuotes: Bool { enabled && editor?.isOnScreen == true }

    /// Puts `quote` after the caret, and gives the text the focus, ready to type after it.
    func insert(_ quote: Quote) {
        guard let editor else { return }
        editor.insertBlock(quote.markdown)
        _ = editor.takeFocus()
    }

    #if os(macOS)
        /// Gives the box's text the focus, its caret where it was; false when it can't have it.
        var takeFocus: () -> Bool = { false }

        /// The keys of the box's image selection, while there's one and the box has the keys: it sees each before the keymap, the
        /// menus, and the text (which would take ⌫, ⌘A, and the arrows). True when it took the key; any other key ends the
        /// selection and goes on.
        var pressImages: ((ImageKey) -> Bool)?

        /// Whether a key types text, or pastes: what goes to the box. Not ↩, ⇥, ⌫, Esc, the arrows, or a shortcut.
        static func types(_ event: NSEvent) -> Bool {
            let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
            if modifiers == .command { return event.charactersIgnoringModifiers?.lowercased() == "v" }
            guard modifiers.isDisjoint(with: [.command, .control]), let text = event.characters else { return false }
            // A dead key types nothing by itself: the next one gets its accent.
            if text.isEmpty { return event.charactersIgnoringModifiers?.isEmpty == false }
            return text.unicodeScalars.allSatisfy { scalar in
                // AppKit's function keys (the arrows, F1) are characters of the private use area.
                scalar.properties.generalCategory != .control && !(0xF700...0xF8FF).contains(scalar.value)
            }
        }
    #endif
}

/// A prompt box its window reaches while it's on screen.
struct LinksPromptBox: ViewModifier {
    let link: PromptBoxLink
    let editor: PromptEditor
    let enabled: Bool
    @Environment(ActionHandler.self) private var actions
    @Environment(\.inModal) private var inModal

    func body(content: Content) -> some View {
        content
            .onAppear {
                link.modal = inModal
                link.editor = editor
                actions.register(box: link)
            }
            #if os(macOS)
                // Not on iOS: the iPhone's split view says its detail is gone right after it shows it. A box that is gone has
                // its text off screen, and goes as the next one comes.
                .onDisappear { actions.unregister(box: link) }
            #endif
            .onChange(of: enabled, initial: true) { _, now in link.enabled = now }
    }
}
