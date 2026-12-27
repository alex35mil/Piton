import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#endif

/// A prompt box as the place typing goes to while nothing that's typed in has the focus (`KeymapContext.Typing`): text
/// selected in the conversation, a widget, the window itself. Each box on screen registers its own with the window's
/// `ActionHandler`, which picks the one in front.
///
/// On the Mac the keys that arrive before the box has the caret are held, in order, and sent again once it does, as they
/// were pressed: the field then takes them as its own (an input method, a dead key, and Paste with images included).
@MainActor
final class PromptTyping {
    /// The modal its box is inside (the floating panel's), or none: the window's own.
    var modal: UUID?
    /// Whether the box takes input.
    var enabled = false

    #if os(macOS)
        /// Gives the box's text the caret, in this window; false when it couldn't.
        var takeCaret: (NSWindow) async -> Bool = { _ in false }
        /// Sends the held keys again, first pressed first. Each goes in front of what's waiting in the app's queue.
        var replay: ([NSEvent]) -> Void = { events in
            for event in events.reversed() { NSApp.postEvent(event, atStart: true) }
        }
        private var held: [NSEvent] = []

        /// Whether keys are waiting for the caret: every later one waits behind them.
        var isHolding: Bool { !held.isEmpty }

        /// Holds a key until the box has the caret. Without it, the keys are dropped: sent again, they'd come back here.
        func hold(_ event: NSEvent, in window: NSWindow) {
            held.append(event)
            guard held.count == 1 else { return }
            Task {
                let took = await takeCaret(window)
                let events = held
                held = []
                if took { replay(events) }
            }
        }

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

#if os(macOS)
    /// A prompt box that takes what's typed elsewhere, while it's on screen.
    struct TakesTyping: ViewModifier {
        let typing: PromptTyping
        let enabled: Bool
        let takeCaret: (NSWindow) async -> Bool
        @Environment(ActionHandler.self) private var actions
        @Environment(\.inModal) private var inModal

        func body(content: Content) -> some View {
            content
                .onAppear {
                    typing.modal = inModal
                    typing.takeCaret = takeCaret
                    actions.register(box: typing)
                }
                .onDisappear { actions.unregister(box: typing) }
                .onChange(of: enabled, initial: true) { _, now in typing.enabled = now }
        }
    }
#endif
