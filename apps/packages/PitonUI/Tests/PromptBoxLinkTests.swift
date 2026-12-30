#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A key pressed in `window`, typing `text`.
    @MainActor
    private func key(
        _ text: String, _ modifiers: NSEvent.ModifierFlags = [], ignoring: String? = nil, in window: NSWindow? = nil
    ) throws -> NSEvent {
        try #require(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
                windowNumber: window?.windowNumber ?? 0, context: nil, characters: text,
                charactersIgnoringModifiers: ignoring ?? text, isARepeat: false, keyCode: 0))
    }

    /// What's typed while nothing that's typed in has the focus goes to the prompt box in front (`PromptBoxLink`).
    @MainActor
    struct PromptBoxLinkTests {
        /// Text and Paste go to the box; the keys that move, edit, or run something stay where they were pressed.
        @Test func onlyTextAndPasteGoToTheBox() throws {
            for text in ["a", "A", "é", "й", "1", " ", "?"] { #expect(PromptBoxLink.types(try key(text)), "\(text)") }
            #expect(PromptBoxLink.types(try key("å", .option, ignoring: "a")))
            #expect(PromptBoxLink.types(try key("", .option, ignoring: "e")), "a dead key")
            #expect(PromptBoxLink.types(try key("v", .command)))
            #expect(!PromptBoxLink.types(try key("c", .command)), "Copy is the selection's")
            #expect(!PromptBoxLink.types(try key("V", [.command, .shift])))
            #expect(!PromptBoxLink.types(try key("a", .control)))
            for text in ["\r", "\t", "\u{1B}", "\u{7F}", "\u{F700}", "\u{F704}"] {
                #expect(!PromptBoxLink.types(try key(text)), "\(text.unicodeScalars.map(\.value))")
            }
        }

        /// Where the focus is decides who takes it: a new area says so in `KeymapContext.typing`.
        @Test func theFocusDecidesWhoTakesTyping() {
            let actions = handler()
            let box = PromptBoxLink()
            box.enabled = true
            actions.register(box: box)
            for context in [KeymapContext.app, .conversation, .sessionList, .prompt] {
                actions.focused = context
                #expect(actions.typingBox === box, "\(context)")
            }
            actions.focused = .question
            #expect(actions.typingBox == nil, "a reason is typed in its own field")
            actions.focused = .conversation
            box.enabled = false
            #expect(actions.typingBox == nil, "a disabled box takes nothing")
            box.enabled = true

            let chat = UUID()
            actions.modals.push(chat) {}
            #expect(actions.typingBox == nil, "a modal is in front")
            actions.floatingModal = chat
            let floating = PromptBoxLink()
            floating.modal = chat
            floating.enabled = true
            actions.register(box: floating)
            #expect(actions.typingBox === floating, "the floating panel's own box")
            actions.unregister(box: floating)
            #expect(actions.typingBox == nil, "never the box under it")
        }

        /// While a question has the keys, its letters and digits are answers, not text for the box.
        @Test func aQuestionWithTheKeysKeepsThem() throws {
            let actions = handler()
            let box = PromptBoxLink()
            box.enabled = true
            actions.register(box: box)
            let card = QuestionCardModel(
                try QuestionCardTests.command(), at: QuestionPlace(session: 7, modal: nil), store: actions.store,
                actions: actions, boxIsEmpty: { true }, layout: { .keys })
            card.appear()
            #expect(card.hasKeys && actions.typingBox == nil)
            actions.returnToPrompt()
            #expect(actions.typingBox === box)
        }
    }

    extension FieldTypingTests {
        /// A real prompt box taking keys pressed elsewhere in its window.
        @MainActor @Suite struct TypingElsewhere {
            /// They arrive in order, at the caret the box had, and nothing it held is replaced.
            @Test func theKeysReachTheBoxInOrder() async throws {
                let actions = handler()
                let draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                draft.edit("say now")
                let window = await KeyWindow.showing(
                    PromptBox(
                        store: actions.store, place: .session(7), draft: draft,
                        images: DraftImages(store: actions.store, draft: draft),
                        placeholder: "Message",
                        send: .live(working: false, send: { _, _ in }, stop: {}, editing: nil, editLast: nil),
                        settings: .testing
                    )
                    .keyDispatch(actions).environment(actions), size: CGSize(width: 600, height: 200))
                let text = try #require(window.promptText)
                #expect(window.firstResponder === text && text.selectedRange().location == 7)
                text.setSelectedRange(NSRange(location: 4, length: 0))

                // As when text is selected in the conversation: the box has lost the focus.
                window.makeFirstResponder(nil)
                await window.settle()
                #expect(window.firstResponder !== text)
                actions.focused = .conversation
                #expect(actions.typingBox?.takeFocus() == true)
                // The key goes on to the window, which gives it to what has the focus by now.
                for letter in ["h", "i", " "] { window.sendEvent(try key(letter, in: window)) }
                await window.settle()
                #expect(window.firstResponder === text)
                #expect(text.string == "say hi now")
                #expect(draft.text == "say hi now")
            }
        }
    }
#endif
