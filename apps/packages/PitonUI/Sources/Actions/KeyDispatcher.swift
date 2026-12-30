import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

extension View {
    /// On iPad a focused field can see Tab before the window shortcut. Leave system combinations
    /// alone, and pass through when this menu or picker doesn't own the key.
    func tabNavigation(_ press: @escaping (KeyChord) -> Bool) -> some View {
        #if os(macOS)
            self  // The key monitor handles Tab before focus traversal and respects marked text.
        #else
            onKeyPress(.tab, phases: .down) { event in
                guard event.modifiers.isDisjoint(with: [.command, .option, .control]) else { return .ignored }
                let chord = KeyChord(.tab, event.modifiers.contains(.shift) ? [.shift] : [])
                return press(chord) ? .handled : .ignored
            }
        #endif
    }

    /// Routes the window's keys through its `ActionHandler`: the keymap decides every key first (`Keymap.resolve`, via
    /// the matcher), and only keys it doesn't bind go on to the menus and the focused view. Shows the pending
    /// sequence at the bottom of the window.
    func keyDispatch(_ handler: ActionHandler) -> some View {
        modifier(KeyDispatch(handler: handler))
    }
}

private struct KeyDispatch: ViewModifier {
    @Environment(\.theme) private var theme
    let handler: ActionHandler
    @FocusedValue(\.keymapContext) private var context

    func body(content: Content) -> some View {
        content
            .onChange(of: context, initial: true) { _, context in handler.focused = context ?? .app }
            .overlay(alignment: .bottom) {
                if let pending = handler.pending {
                    Text(pending.map(KeyEquivalents.display).joined(separator: " ") + " …")
                        .font(.callout.monospaced())
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(theme.overlay, in: Capsule())
                        .overlay(Capsule().stroke(theme.accent.fg.opacity(0.6), lineWidth: theme.borderWidth))
                        .padding(.bottom, 12)
                        .allowsHitTesting(false)
                }
            }
            #if os(macOS)
                .background(MacKeyMonitor(handler: handler))
            #else
                .background(TouchKeyShortcuts(handler: handler))
            #endif
    }
}

#if os(macOS)
    /// A local key-down monitor for the window it's in. It turns the key code into a chord (by position), asks the
    /// handler, and consumes the key unless the keymap doesn't bind it.
    private struct MacKeyMonitor: NSViewRepresentable {
        let handler: ActionHandler

        func makeNSView(context: Context) -> MonitorView {
            let view = MonitorView()
            view.handler = handler
            return view
        }

        func updateNSView(_ view: MonitorView, context: Context) {
            view.handler = handler
        }

        final class MonitorView: NSView {
            var handler: ActionHandler?
            private var monitor: Any?

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                guard let window else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self, weak window] event in
                    guard let self, let window, let handler = self.handler else { return event }
                    // Here, not in a monitor of its own: AppKit calls a window's monitors in no order it promises.
                    if event.window === window,
                        MainActor.assumeIsolated({ handler.pressImages(ImageKey(event)) })
                    {
                        return nil
                    }
                    guard let chord = KeyEquivalents.chord(event) else { return event }
                    // The window itself, or a sheet on it (a sheet on a sheet too): a modal's Esc and ⌘W arrive in
                    // the sheet's window.
                    var owner = event.window
                    while let parent = owner?.sheetParent { owner = parent }
                    guard owner === window else { return event }
                    // Esc while an input method composes (marked text) cancels the composition, not the modal.
                    let composing = (event.window?.firstResponder as? NSTextInputClient)?.hasMarkedText() ?? false
                    let consumed = MainActor.assumeIsolated {
                        // The topmost picker (in this window): its keys, and Esc closing its menu or stepping back,
                        // before Esc and ⌘W close it. While an input method composes, its plain keys (↩ commits,
                        // Esc cancels, the arrows pick) are the composition's.
                        if !(composing && !chord.hasCommandModifier) {
                            if handler.activeOverlayKeys?.press(chord) == true || handler.pressInPicker(chord) {
                                return true
                            }
                        }
                        // Esc and ⌘W put an expanded prompt back first.
                        if ModalStack.closes(chord), !(composing && chord == KeyChord(.escape)), handler.shrinkPrompt()
                        {
                            return true
                        }
                        // In the floating panel's box, Esc cancels an edit of a queued message before it closes the panel.
                        if chord == KeyChord(.escape), !composing, handler.screenUncovered,
                            handler.floatingModal != nil,
                            handler.canRun(.cancelEdit, on: handler.path)
                        {
                            handler.perform(.cancelEdit, on: handler.path)
                            return true
                        }
                        // In a step of the panel's question too, back a step, and in its find bar, which closes.
                        if chord == KeyChord(.escape), !composing, handler.escapeInFloatingPanel() { return true }
                        // ⌘W closes a find bar in front, in the panel or the window.
                        if chord == KeyChord(.w, [.command]), handler.closeFindBar() { return true }
                        // Esc and ⌘W close the topmost modal first, wherever focus is in it.
                        if ModalStack.closes(chord), !(composing && chord == KeyChord(.escape)),
                            handler.modals.closeTop()
                        {
                            return true
                        }
                        // ⌘W and ⌘C with no modal: the Inspector's, before the window and Edit menus (⌘C only with no
                        // text selected: a selection is the Edit menu's to copy). Its other keys are keymap bindings.
                        let selected =
                            switch event.window?.firstResponder {
                            case let text as NSTextView: text.selectedRanges.contains { $0.rangeValue.length > 0 }
                            case let code as CodeCanvasView: code.hasSelection
                            default: false
                            }
                        if handler.pressInInspector(chord, textSelected: selected) { return true }
                        // ⌘W with the Review Panel over the window.
                        if handler.pressInReviewPanel(chord) { return true }
                        // ⌘C on a question's page copies its address.
                        if chord == KeyChord(.c, [.command]), !selected, handler.answering?.copyLink() == true {
                            return true
                        }
                        // Only the window's own keys go to the keymap; while an input method composes, some are the
                        // composition's.
                        guard event.window === window, !(composing && handler.leavesToComposition(chord)) else {
                            return false
                        }
                        // ↩ held since before the question appeared (sending a message) never answers it.
                        if event.isARepeat, chord.key == .return, handler.answering != nil { return true }
                        switch handler.press(chord, held: event.isARepeat) {
                        case .passThrough: return self.typeInBox(event, in: window)
                        case .run, .pending, .cancelled, .off: return true
                        }
                    }
                    return consumed ? nil : event
                }
            }

            /// Text typed or pasted while nothing that's typed in has the focus (text selected in the conversation, a
            /// widget) goes to the prompt box in front, the caret with it: the box has the focus by the time the event goes
            /// on. True when the box can't have it: the key is dropped.
            private func typeInBox(_ event: NSEvent, in window: NSWindow) -> Bool {
                if let editor = window.firstResponder as? NSTextView, editor.isEditable { return false }
                guard PromptBoxLink.types(event), let box = handler?.typingBox else { return false }
                return !box.takeFocus()
            }

            override func removeFromSuperview() {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                super.removeFromSuperview()
            }
        }
    }
#else
    /// iOS has no key monitor. The window registers hidden shortcuts for the first chords active on the focus path
    /// that no menu item already shows; while a sequence is pending, `PendingKeyCatcher` becomes first responder and
    /// takes every key, so typing doesn't reach the composer and a key that matches nothing cancels.
    private struct TouchKeyShortcuts: View {
        let handler: ActionHandler

        var body: some View {
            ZStack {
                ForEach(handler.keymapShortcuts, id: \.self) { chord in
                    Button("") { _ = handler.press(chord, held: HardwareKeyboard.shared.repeats(chord)) }
                        .keyboardShortcut(KeyEquivalents.shortcut(chord))
                        .opacity(0)
                        .accessibilityHidden(true)
                }
                // A picker on top: its keys, and Esc and ⌘W through it (Esc closes its menu or steps back first).
                if handler.activePicker != nil {
                    ForEach(pickerChords, id: \.self) { chord in
                        Button("") { _ = handler.pressInPicker(chord) }
                            .keyboardShortcut(KeyEquivalents.shortcut(chord))
                            .opacity(0)
                            .accessibilityHidden(true)
                    }
                } else if !handler.modals.isEmpty {
                    // Esc and ⌘W close the topmost modal (an overlay in this window; a sheet has its own
                    // `.modalKeys()`).
                    ModalKeyButtons(
                        modals: handler.modals, escape: handler.escapeBeforeModal, close: handler.closeBeforeModal)
                    if let keys = handler.activeOverlayKeys {
                        // Esc is registered above, once: of two, only the first would run.
                        ForEach(keys.chords.filter { $0 != KeyChord(.escape) }, id: \.self) { chord in
                            Button("") { _ = handler.activeOverlayKeys?.press(chord) }
                                .keyboardShortcut(KeyEquivalents.shortcut(chord))
                                .opacity(0)
                                .accessibilityHidden(true)
                        }
                    }
                } else if handler.expandedPrompt != nil {
                    ModalKeyButtons(
                        modals: handler.modals, escape: handler.escapeBeforeModal, close: handler.closeBeforeModal)
                } else if handler.finding {
                    // ⌘W closes the find bar, as on the Mac, after a prompt's suggestions.
                    Button("") { _ = handler.closeBeforeModal() }
                        .keyboardShortcut("w", modifiers: .command)
                        .opacity(0)
                        .accessibilityHidden(true)
                } else if handler.reviewPanelCovers {
                    Button("") { _ = handler.pressInReviewPanel(KeyChord(.w, [.command])) }
                        .keyboardShortcut("w", modifiers: .command)
                        .opacity(0)
                        .accessibilityHidden(true)
                } else if handler.inspector != nil {
                    // ⌘W, as on the Mac (its other keys are keymap bindings, registered above). ⌘C stays the
                    // system's: a shortcut here would take it from a selection it can't see; the bar's copy button
                    // copies what the Inspector shows.
                    Button("") {
                        _ = handler.pressInInspector(KeyChord(.w, [.command]), textSelected: false)
                    }
                    .keyboardShortcut("w", modifiers: .command)
                    .opacity(0)
                    .accessibilityHidden(true)
                }
                if handler.modals.isEmpty, let keys = handler.activeOverlayKeys {
                    // The flag's note being edited over the prompt box, its suggestions, a comment on the mockup, an area with
                    // the focus. Esc and ⌘W over an expanded prompt, and ⌘W over a find bar, are registered above, and ask
                    // these first.
                    let chords = keys.chords.filter { chord in
                        if handler.expandedPrompt != nil { return !ModalStack.closes(chord) }
                        return !handler.finding || chord != KeyChord(.w, [.command])
                    }
                    ForEach(chords, id: \.self) { chord in
                        Button("") { _ = handler.activeOverlayKeys?.press(chord) }
                            .keyboardShortcut(KeyEquivalents.shortcut(chord))
                            .opacity(0)
                            .accessibilityHidden(true)
                    }
                }
                if handler.pending != nil {
                    PendingKeyCatcher(handler: handler)
                        .frame(width: 0, height: 0)
                }
            }
            .allowsHitTesting(false)
        }

        /// The topmost picker's first chords (its page and selected row's), and Esc and ⌘W. A key whose action gives it
        /// back (→ and ←: the caret's while a query is typed) only while that action can run: a shortcut takes its key
        /// whatever it returns.
        private var pickerChords: [KeyChord] {
            guard let model = handler.activePicker?.model else { return [] }
            let bound = handler.keymap.active(on: model.path, kind: model.kind).filter { binding in
                guard case .action(let action) = binding.binding else { return false }
                switch action.pickerUse {
                case .none: return false
                case .move, .entry: return !action.passesThroughWhenUnavailable || model.canRun(action)
                }
            }
            .map(\.sequence.first)
            return Array(Set(bound + [KeyChord(.escape), KeyChord(.w, [.command])]))
        }

    }

    /// Takes first responder while a sequence is pending and hands every key press to the handler; gives focus back
    /// to whoever had it when the sequence ends.
    private struct PendingKeyCatcher: UIViewRepresentable {
        let handler: ActionHandler

        func makeUIView(context: Context) -> CatcherView {
            let view = CatcherView()
            view.handler = handler
            return view
        }

        func updateUIView(_ view: CatcherView, context: Context) {
            view.handler = handler
        }

        static func dismantleUIView(_ view: CatcherView, coordinator: ()) {
            view.restore()
        }

        final class CatcherView: UIView {
            var handler: ActionHandler?
            private weak var previous: UIResponder?

            override var canBecomeFirstResponder: Bool { true }

            override func didMoveToWindow() {
                super.didMoveToWindow()
                guard window != nil else { return }
                previous = UIResponder.current
                becomeFirstResponder()
            }

            func restore() {
                resignFirstResponder()
                previous?.becomeFirstResponder()
            }

            /// Modifier keys pressed on their own: they start the next chord, so they never cancel.
            private static let modifiers: Set<UIKeyboardHIDUsage> = [
                .keyboardLeftGUI, .keyboardRightGUI, .keyboardLeftShift, .keyboardRightShift,
                .keyboardLeftControl, .keyboardRightControl, .keyboardLeftAlt, .keyboardRightAlt,
                .keyboardCapsLock,
            ]

            override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
                guard let handler, let key = presses.first?.key else { return }
                if Self.modifiers.contains(key.keyCode) { return }
                guard let chord = KeyChord(key) else {
                    handler.cancelPending()
                    return
                }
                _ = handler.press(chord)
            }
        }
    }

    extension UIResponder {
        private static weak var found: UIResponder?

        /// The current first responder.
        static var current: UIResponder? {
            found = nil
            UIApplication.shared.sendAction(#selector(record), to: nil, from: nil, for: nil)
            return found
        }

        @objc private func record() {
            UIResponder.found = self
        }
    }

    extension KeyChord {
        /// A UIKit key press as a chord: the US key that types its unmodified character.
        @MainActor init?(_ key: UIKey) {
            var modifiers: Set<Modifier> = []
            if key.modifierFlags.contains(.control) { modifiers.insert(.control) }
            if key.modifierFlags.contains(.alternate) { modifiers.insert(.option) }
            if key.modifierFlags.contains(.shift) { modifiers.insert(.shift) }
            if key.modifierFlags.contains(.command) { modifiers.insert(.command) }
            let named: [UIKeyboardHIDUsage: Key] = [
                .keyboardReturnOrEnter: .return, .keyboardTab: .tab, .keyboardSpacebar: .space,
                .keyboardDeleteOrBackspace: .delete, .keyboardDeleteForward: .forwardDelete,
                .keyboardEscape: .escape, .keyboardUpArrow: .up, .keyboardDownArrow: .down,
                .keyboardLeftArrow: .left, .keyboardRightArrow: .right, .keyboardHome: .home, .keyboardEnd: .end,
                .keyboardPageUp: .pageUp, .keyboardPageDown: .pageDown,
            ]
            if let found = named[key.keyCode] {
                self.init(found, modifiers)
            } else if let character = key.charactersIgnoringModifiers.first, let found = Key(usCharacter: character) {
                self.init(found, modifiers)
            } else {
                return nil
            }
        }
    }
#endif
