#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A question's card: its keys through the keymap, when it takes them, and how tall it is.
    @MainActor
    struct QuestionCardTests {
        private final class Clock {
            var now = ContinuousClock.now
            func wait() { now += QuestionCardModel.settling }
        }

        static func command(_ text: String = "git push origin main", id: String = "c", waiting: Int = 0) throws -> Question
        {
            let side = { (id: String, label: String) -> JSON in
                .object(["id": .string(id), "label": .string(label), "recommended": .bool(false)])
            }
            return try JSON.object([
                "id": .string(id), "class": .string("approval"),
                "title": .string("Run this on the host, outside the sandbox?"),
                "asker": .object([
                    "kind": .string("agent"),
                    "reason": .string("The push signs in with your SSH agent, and the sandbox can't reach it."),
                ]),
                "subject": .object(["kind": .string("command"), "command": .string(text)]),
                "notes": .array([
                    .object(["text": .string("It runs as you, with no sandbox."), "tone": .string("plain")])
                ]),
                "details": .array([
                    .object([
                        "title": .string("What the sandbox blocked"), "role": .string("context"),
                        "lines": .array([.string("network-outbound"), .string("file-read-data ~/.ssh/config")]),
                    ])
                ]),
                "fields": .array([
                    .object([
                        "id": .string("runtime"), "label": .string("Run in"), "kind": .string("choice"),
                        "options": .array([side("sandbox", "Sandbox"), side("host", "Host")]),
                        "chosen": .object(["option": .string("host")]), "own": .bool(false),
                    ])
                ]),
                "answers": .array([
                    .object(["label": .string("Allow once"), "answer": .string("once"), "loses_work": .bool(false)]),
                    .object(["label": .string("Allow for this session"), "answer": .string("session")]),
                    .object([
                        "label": .string("Always allow"), "answer": .string("always"),
                        "fields": .array([
                            .object([
                                "id": .string("pattern"), "label": .string("Commands that match"),
                                "kind": .string("text"), "value": .string("git push *"), "multiline": .bool(false),
                                "required": .bool(true),
                            ])
                        ]),
                    ]),
                    .object(["label": .string("Deny"), "answer": .string("deny"), "reason": .bool(true)]),
                ]),
                "deadline": .integer(Int64(Date.now.timeIntervalSince1970 * 1000) + 540_000),
                "waiting": .integer(Int64(waiting)),
            ]).decode(Question.self)
        }

        private func card(
            _ question: Question, _ actions: ActionHandler, clock: Clock, modal: UUID? = nil
        ) -> QuestionCardModel {
            actions.focused = .prompt
            let model = QuestionCardModel(
                question, at: QuestionPlace(session: 7, modal: modal), store: actions.store, actions: actions,
                layout: { .keys }, now: { clock.now })
            model.appear()
            clock.wait()
            return model
        }

        /// The question takes no keys until \u{21E5}, and gives them back; what's typed until then is the box's.
        @Test func tabMovesBetweenThePromptAndTheQuestion() throws {
            let actions = handler()
            actions.focused = .prompt
            #expect(actions.press(KeyChord(.tab)) == .passThrough, "nothing is asked")
            let card = card(try Self.command(), actions, clock: Clock())
            #expect(!card.hasKeys)
            #expect(actions.path == KeymapContext.prompt.path)
            #expect(actions.press(KeyChord(.digit2)) == .passThrough)
            #expect(actions.press(KeyChord(.tab)) == .run(.answerQuestion))
            #expect(card.hasKeys)
            #expect(actions.path == KeymapContext.questionRows.path)
            #expect(actions.press(KeyChord(.tab)) == .run(.returnToPrompt))
            #expect(!card.hasKeys)
            _ = actions.press(KeyChord(.tab))
            #expect(actions.press(KeyChord(.escape)) == .run(.goBackInQuestion))
            #expect(!card.hasKeys)
        }

        /// \u{21A9} and \u{2318}\u{21A9} alone never approve; a number or a chosen row does.
        @Test func returnAloneNeverApproves() throws {
            let actions = handler()
            let card = card(try Self.command(), actions, clock: Clock())
            _ = actions.press(KeyChord(.tab))
            #expect(actions.press(KeyChord(.return)) != .passThrough)
            #expect(actions.press(KeyChord(.return, [.command])) != .passThrough)
            #expect(!card.isSending && card.open.step == nil)
            _ = actions.press(KeyChord(.left))
            #expect(card.open.form.picked("runtime") == .option("sandbox"))
            _ = actions.press(KeyChord(.d))
            #expect(card.open.isUnfolded(card.open.form.details[0]))
            _ = actions.press(KeyChord(.down))
            _ = actions.press(KeyChord(.down))
            _ = actions.press(KeyChord(.return))
            #expect(card.isSending, "Allow once")
            _ = actions.press(KeyChord(.digit3))
            #expect(card.open.step == nil, "one answer at a time")
        }

        /// In a text field the keys that type are the field's; \u{21E5}, \u{21A9}, and Esc stay the question's.
        @Test func typingAReasonKeepsItsLetters() throws {
            let actions = handler()
            let card = card(try Self.command(), actions, clock: Clock())
            _ = actions.press(KeyChord(.tab))
            _ = actions.press(KeyChord(.digit3))
            #expect(card.open.step == .deny && card.field == .reason)
            #expect(actions.path == KeymapContext.question.path)
            for key in [Key.d, .digit1, .right, .space, .delete] {
                #expect(actions.press(KeyChord(key)) == .passThrough, "\(key)")
            }
            card.text(.reason).wrappedValue = "Not yet"
            _ = actions.press(KeyChord(.escape))
            #expect(card.open.step == nil && card.hasKeys, "back a step first")
            _ = actions.press(KeyChord(.digit3))
            _ = actions.press(KeyChord(.return))
            #expect(card.isSending)
        }

        /// A key pressed as one question replaces another does nothing in the one that just appeared.
        @Test func aQuestionThatJustAppearedTakesNothing() throws {
            let actions = handler()
            let clock = Clock()
            let first = card(try Self.command(id: "a", waiting: 1), actions, clock: clock)
            _ = actions.press(KeyChord(.tab))
            let second = QuestionCardModel(
                try Self.command(id: "b"), at: first.place, store: actions.store, actions: actions,
                layout: { .keys }, now: { clock.now })
            second.appear()
            first.disappear()
            #expect(second.hasKeys, "the keys stay with the questions")
            _ = actions.press(KeyChord(.digit2))
            second.press(.answer(.once))
            #expect(!second.isSending)
            clock.wait()
            _ = actions.press(KeyChord(.digit2))
            #expect(second.isSending)
            second.disappear()
            actions.noQuestion(at: second.place)
            actions.focused = .prompt
            #expect(actions.path == KeymapContext.prompt.path)
        }

        /// In the floating chat, Esc goes back in the question before it closes the chat; the window's question under it
        /// has no keys.
        @Test func theQuestionInFrontHasTheKeys() throws {
            let actions = handler()
            let window = card(try Self.command(), actions, clock: Clock())
            _ = actions.press(KeyChord(.tab))
            let chat = UUID()
            actions.modals.push(chat) {}
            actions.floatingModal = chat
            #expect(!window.hasKeys)
            #expect(!actions.escapeInFloatingQuestion())
            let floating = card(try Self.command(id: "f"), actions, clock: Clock(), modal: chat)
            _ = actions.press(KeyChord(.tab))
            #expect(floating.hasKeys)
            #expect(actions.path.prefix(2) == [.app, .floatingChat])
            #expect(actions.escapeInFloatingQuestion())
            #expect(!floating.hasKeys)
            #expect(!actions.escapeInFloatingQuestion(), "now it closes the chat")
        }

        /// The title and the answers stay in place while they fit with some of the rest; else all of it scrolls.
        @Test func theCardNeverPassesItsRoom() {
            let heights = QuestionCard.Heights(header: 60, content: 900, answers: 150, hints: 20)
            #expect(heights.pins(in: 400))
            #expect(heights.scrolled(in: 400) == 170)
            #expect(heights.scrolled(in: 2000) == 900, "no taller than what it says")
            #expect(!heights.pins(in: 300))
            #expect(heights.scrolled(in: 300) == 280)
            let short = QuestionCard.Heights(header: 60, content: 30, answers: 100, hints: 0)
            #expect(short.pins(in: 190))
            #expect(short.scrolled(in: 190) == 30)
        }

        /// A long command in a short room: the card is as tall as the room, and the keys read it to its end.
        @Test(arguments: [240.0, 420.0]) func aLongQuestionFitsAndScrolls(room: CGFloat) async throws {
            let actions = handler()
            actions.focused = .prompt
            let clock = Clock()
            let long = String(repeating: "cargo test --package piton -- sandboxed::blocks ", count: 80)
            let question = try Self.command(long)
            let model = QuestionCardModel(
                question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                layout: { .keys }, now: { clock.now })
            let sized = Sized()
            let window = await FieldTypingTests.KeyWindow.showing(
                VStack {
                    QuestionCard(model: model, question: question, room: room, diff: { throw CancellationError() })
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.height
                        } action: {
                            sized.height = $0
                        }
                    Spacer(minLength: 0)
                }
                .environment(actions), size: CGSize(width: 375, height: 700))
            #expect(sized.height <= room + 0.5)
            #expect(sized.height > room - 2)
            clock.wait()
            _ = actions.press(KeyChord(.tab))
            #expect(model.overflows)
            let scroll = try #require(window.contentView.flatMap(Self.scroll))
            for _ in 0..<60 { model.press(.scroll(1)); await window.settle() }
            let end = (scroll.documentView?.frame.height ?? 0) - scroll.contentView.bounds.height
            #expect(abs(scroll.contentView.bounds.minY - end) < 2, "\(scroll.contentView.bounds.minY) of \(end)")
        }

        private final class Sized { var height: CGFloat = 0 }

        private static func scroll(in view: NSView) -> NSScrollView? {
            if let scroll = view as? NSScrollView { return scroll }
            return view.subviews.lazy.compactMap(scroll).first
        }
    }
#endif
