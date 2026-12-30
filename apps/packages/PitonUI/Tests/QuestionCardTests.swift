#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// A question's card: its keys through the keymap, when it takes them, and how tall it is.
    @MainActor
    struct QuestionCardTests {
        private final class Clock {
            var now = ContinuousClock.now
            func wait() { now += QuestionCardModel.settling }
        }

        static func command(_ text: String = "git push origin main", id: String = "c", waiting: Int = 0) throws
            -> Question
        {
            try commandLine(text, id: id, waiting: waiting).decode(Question.self)
        }

        /// The same as the host sends it.
        static func commandLine(_ text: String = "git push origin main", id: String = "c", waiting: Int = 0) -> JSON {
            let side = { (id: String, label: String) -> JSON in
                .object(["id": .string(id), "label": .string(label), "recommended": .bool(false)])
            }
            return .object([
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
            ])
        }

        private func card(
            _ question: Question, _ actions: ActionHandler, clock: Clock, modal: UUID? = nil, boxIsEmpty: Bool = false
        ) -> QuestionCardModel {
            actions.focused = .prompt
            let model = QuestionCardModel(
                question, at: QuestionPlace(session: 7, modal: modal), store: actions.store, actions: actions,
                boxIsEmpty: { boxIsEmpty }, layout: { .keys }, now: { clock.now })
            model.appear()
            clock.wait()
            return model
        }

        /// Over an empty prompt box a question takes the keys as it appears, its first answer selected.
        @Test func aQuestionTakesTheKeysFromAnEmptyBox() throws {
            let actions = handler()
            let card = card(try Self.command(), actions, clock: Clock(), boxIsEmpty: true)
            #expect(card.hasKeys)
            #expect(actions.path == KeymapContext.questionRows.path)
            #expect(card.open.highlighted == .answer(.once))
            _ = actions.press(KeyChord(.escape))
            #expect(card.hasKeys, "Esc only leaves a step")
            _ = actions.press(KeyChord(.return))
            #expect(card.isSending)
        }

        /// While the user writes something, it takes no keys until ⇥; what's typed until then is the box's.
        @Test func tabMovesFromThePromptToTheQuestion() throws {
            let actions = handler()
            actions.focused = .prompt
            #expect(actions.press(KeyChord(.tab)) == .passThrough, "nothing is asked")
            let card = card(try Self.command(), actions, clock: Clock())
            #expect(!card.hasKeys)
            #expect(actions.path == KeymapContext.prompt.path)
            #expect(actions.press(KeyChord(.digit2)) == .passThrough)
            #expect(actions.press(KeyChord(.tab)) == .run(.answerQuestion))
            #expect(card.hasKeys)
            #expect(actions.press(KeyChord(.tab)) == .run(.selectNextQuestionField))
            #expect(card.hasKeys && card.open.highlighted == .answer(.session))
        }

        /// The keys of a list: R flips the switch from any row, D unfolds, → and ← go into a step and back, a number
        /// answers.
        @Test func theKeysOfAList() throws {
            let actions = handler()
            let card = card(try Self.command(), actions, clock: Clock(), boxIsEmpty: true)
            _ = actions.press(KeyChord(.r))
            #expect(card.open.form.picked("runtime") == .option("sandbox"))
            #expect(card.open.highlighted == .answer(.once))
            _ = actions.press(KeyChord(.d))
            #expect(card.open.isUnfolded(card.open.form.details[0]))
            _ = actions.press(KeyChord(.space))
            #expect(!card.isSending, "Space answers nothing")
            _ = actions.press(KeyChord(.down))
            _ = actions.press(KeyChord(.down))
            _ = actions.press(KeyChord(.right))
            #expect(card.open.step == .always)
            _ = actions.press(KeyChord(.escape))
            #expect(card.open.step == nil)
            _ = actions.press(KeyChord(.digit5))
            #expect(card.open.step == .deny, "with a reason")
            _ = actions.press(KeyChord(.escape))
            _ = actions.press(KeyChord(.digit2))
            #expect(card.isSending, "Allow for this session")
            _ = actions.press(KeyChord(.digit5))
            #expect(card.open.step == nil, "one answer at a time")
        }

        /// A form of texts alone unfolds its details too: D types there, and \u{21E7}\u{2318}D doesn't.
        @Test func detailsUnfoldFromAText() throws {
            let question = try JSON.object([
                "id": .string("t"), "class": .string("input"), "title": .string("Why?"),
                "asker": .object(["kind": .string("extension")]), "waiting": .integer(0),
                "details": .array([
                    .object([
                        "title": .string("Files"), "lines": .array([.string("a")]), "role": .string("context"),
                    ])
                ]),
                "fields": .array([
                    .object([
                        "id": .string("text"), "label": .string(""), "kind": .string("text"),
                        "value": .string(""), "multiline": .bool(false), "required": .bool(false),
                    ])
                ]),
                "answers": .array([.object(["label": .string("Send"), "answer": .string("send")])]),
            ]).decode(Question.self)
            let actions = handler()
            let card = card(question, actions, clock: Clock(), boxIsEmpty: true)
            #expect(card.open.isTyping && actions.press(KeyChord(.d)) == .passThrough)
            #expect(actions.press(KeyChord(.d, [.shift, .command])) == .run(.toggleQuestionDetails))
            #expect(card.open.isUnfolded(card.open.form.details[0]))
        }

        /// \u{2303}C says no at once, as it stops a command in a terminal.
        @Test func controlCDenies() throws {
            let actions = handler()
            let card = card(try Self.command(), actions, clock: Clock(), boxIsEmpty: true)
            #expect(actions.press(KeyChord(.c, [.control])) == .run(.refuseQuestion))
            #expect(card.isSending)
            #expect(
                actions.press(KeyChord(.c, [.control]), held: true) == .run(.refuseQuestion), "never Stop meanwhile")
        }

        /// What sends and what breaks the line in a question's text is what does in the prompt box, rebound or not.
        @Test func aTextTakesThePromptBoxsKeys() throws {
            let actions = handler()
            func key(_ chord: KeyChord) -> ActionHandler.TextKey? { actions.textKey(chord)?.key }
            #expect(key(KeyChord(.return)) == .submit)
            #expect(key(KeyChord(.return, [.option])) == .submit)
            #expect(key(KeyChord(.return, [.shift])) == .newline)
            #expect(key(KeyChord(.return, [.command])) == nil)
            #expect(actions.textChords.isEmpty, "no question is typed in")
            let card = card(try Self.command(), actions, clock: Clock(), boxIsEmpty: true)
            _ = actions.press(KeyChord(.digit5))
            #expect(card.open.isTyping)
            #expect(
                Set(actions.textChords) == [
                    KeyChord(.return), KeyChord(.return, [.option]), KeyChord(.return, [.shift]),
                ])
            #expect(actions.press(KeyChord(.return, [.shift])) == .run(.insertNewline))
            #expect(!card.isSending)
            card.text(.reason).wrappedValue = "Not yet"
            #expect(actions.press(KeyChord(.return)) == .run(.sendOrSteer))
            #expect(card.isSending)
        }

        /// A form with a field that opens a step: \u{21A9} goes into it, and \u{2318}\u{21A9} sends, from a text too and
        /// also when it's what sends the prompt box.
        @Test(arguments: [false, true]) func commandReturnSendsAFormWithSteps(boxSendsOnIt: Bool) throws {
            let options = JSON.array(
                ["S", "M"].map {
                    .object(["id": .string($0), "label": .string($0), "recommended": .bool(false)])
                })
            let question = try JSON.object([
                "id": .string("n"), "class": .string("input"), "title": .string("Set up"),
                "asker": .object(["kind": .string("agent")]), "waiting": .integer(0),
                "fields": .array([
                    .object([
                        "id": .string("size"), "label": .string("Size"), "kind": .string("choice"),
                        "own": .bool(true), "chosen": .object(["option": .string("S")]), "options": options,
                    ]),
                    .object([
                        "id": .string("name"), "label": .string("Name"), "kind": .string("text"),
                        "value": .string("a"), "multiline": .bool(false), "required": .bool(false),
                    ]),
                ]),
                "answers": .array([.object(["label": .string("Send"), "answer": .string("send")])]),
            ]).decode(Question.self)
            let actions = handler()
            if boxSendsOnIt {
                let fixture = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                    .appending(path: "../../PitonKit/Tests/Fixtures/daemon.json")
                let line = try JSONDecoder().decode(JSON.self, from: Data(contentsOf: fixture))
                guard case .object(var state)? = line["state"] else { throw CancellationError() }
                state["keyboard_shortcuts"] = .array([
                    .object([
                        "context": .array([.string("prompt")]),
                        "bindings": .object(["command+return": .string("prompt.send_or_steer")]),
                    ])
                ])
                actions.store.daemon = try JSON.object(state).decode(DaemonState.self)
                #expect(actions.textKey(KeyChord(.return, [.command]))?.key == .submit)
            }
            let card = card(question, actions, clock: Clock(), boxIsEmpty: true)
            #expect(actions.press(KeyChord(.return)) == .run(.chooseQuestionRow))
            #expect(card.open.step == .options(.init("size")) && !card.isSending)
            _ = actions.press(KeyChord(.return))
            #expect(card.open.step == nil && !card.isSending)
            _ = actions.press(KeyChord(.tab))
            #expect(card.open.isTyping)
            #expect(actions.press(KeyChord(.return, [.command])) == .run(.sendQuestion))
            #expect(card.isSending)
        }

        /// In a text field the keys that type are the field's; Esc stays the question's.
        @Test func typingAReasonKeepsItsLetters() throws {
            let actions = handler()
            let card = card(try Self.command(), actions, clock: Clock(), boxIsEmpty: true)
            _ = actions.press(KeyChord(.digit5))
            #expect(card.open.step == .deny && card.field == .reason)
            #expect(actions.path == KeymapContext.question.path)
            for key in [Key.d, .r, .digit1, .right, .space, .delete] {
                #expect(actions.press(KeyChord(key)) == .passThrough, "\(key)")
            }
            card.text(.reason).wrappedValue = "Not yet"
            _ = actions.press(KeyChord(.escape))
            #expect(card.open.step == nil && card.hasKeys, "back a step")
            _ = actions.press(KeyChord(.digit5))
            #expect(card.open.text(.reason) == "Not yet")
            _ = actions.press(KeyChord(.return))
            #expect(card.isSending)
        }

        /// While an input method composes in a question's field, its plain keys are its own: \u{21A9} commits the text, it
        /// doesn't send the reason. In the prompt box only Esc is, as before.
        @Test func aCompositionKeepsItsKeys() throws {
            let actions = handler()
            _ = card(try Self.command(), actions, clock: Clock())
            #expect(actions.leavesToComposition(KeyChord(.escape)))
            #expect(!actions.leavesToComposition(KeyChord(.return)))
            _ = actions.press(KeyChord(.tab))
            _ = actions.press(KeyChord(.digit5))
            for key in [Key.return, .up, .down, .escape, .tab] {
                #expect(actions.leavesToComposition(KeyChord(key)), "\(key)")
            }
            #expect(!actions.leavesToComposition(KeyChord(.return, [.command])))
        }

        /// A key pressed as one question replaces another does nothing in the one that just appeared.
        @Test func aQuestionThatJustAppearedTakesNothing() throws {
            let actions = handler()
            let clock = Clock()
            let first = card(try Self.command(id: "a", waiting: 1), actions, clock: clock)
            _ = actions.press(KeyChord(.tab))
            let second = QuestionCardModel(
                try Self.command(id: "b"), at: first.place, store: actions.store, actions: actions,
                boxIsEmpty: { false }, layout: { .keys }, now: { clock.now })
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

        /// In the floating panel, Esc leaves a question's step before it closes the panel; the window's question under it
        /// has no keys.
        @Test func theQuestionInFrontHasTheKeys() throws {
            let actions = handler()
            let window = card(try Self.command(), actions, clock: Clock())
            _ = actions.press(KeyChord(.tab))
            let chat = UUID()
            actions.modals.push(chat) {}
            actions.floatingModal = chat
            #expect(!window.hasKeys)
            #expect(!actions.escapeInFloatingPanel())
            let floating = card(try Self.command(id: "f"), actions, clock: Clock(), modal: chat)
            _ = actions.press(KeyChord(.tab))
            #expect(floating.hasKeys)
            #expect(actions.path.prefix(2) == [.app, .floatingPanel])
            _ = actions.press(KeyChord(.digit5))
            #expect(floating.open.step == .deny)
            #expect(actions.escapeInFloatingPanel())
            #expect(floating.open.step == nil && floating.hasKeys)
            #expect(!actions.escapeInFloatingPanel(), "now it closes the panel")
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
                boxIsEmpty: { false }, layout: { .keys }, now: { clock.now })
            let sized = Sized()
            let window = await FieldTypingTests.KeyWindow.showing(
                VStack {
                    QuestionCard(model: model, question: question, room: room, diffs: { throw CancellationError() })
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.height
                        } action: {
                            sized.height = $0
                        }
                    Spacer(minLength: 0)
                }
                .environment(actions).environment(\.scrollAnimates, false), size: CGSize(width: 375, height: 700))
            #expect(sized.height <= room + 0.5)
            #expect(sized.height > room - 2)
            clock.wait()
            _ = actions.press(KeyChord(.tab))
            #expect(model.overflows)
            let scroll = try #require(window.contentView.flatMap(Self.scroll))
            let end = try await scrollToEnd(model, in: scroll, limit: 60)
            #expect(abs(scroll.contentView.bounds.minY - end) < 2, "\(scroll.contentView.bounds.minY) of \(end)")
        }

        /// Long diffs with a line wider than the card: they wrap, so the keys that scroll down read all of every one.
        @Test(arguments: [1, 3]) func longDiffsAreReadToTheirEnd(files: Int) async throws {
            let actions = handler()
            let lines = (1...80).map { n in String(repeating: "word ", count: n == 9 ? 60 : 2) + #"\n"# }
            let change = try JSONDecoder().decode(
                FileDiff.self,
                from: Data(
                    #"""
                    {"path": "/w/a.toml", "diff": {"kind": "files",
                        "blocks": [{"kind": "changed", "old": 1, "removed": 0, "new": 1, "added": 80}],
                        "old": {"code": {"text": ""}}, "new": {"code": {"text": "\#(lines.joined())"}}}}
                    """#.utf8))
            let question = try JSON.object([
                "id": .string("w"), "class": .string("approval"), "title": .string("Write a.toml?"),
                "asker": .object(["kind": .string("agent")]), "waiting": .integer(0),
                "subject": .object([
                    "kind": .string("changes"),
                    "files": .array((1...files).map { .object(["path": .string("/w/\($0).toml")]) }),
                ]),
                "answers": .array([
                    .object(["label": .string("Write"), "answer": .string("once"), "loses_work": .bool(false)])
                ]),
            ]).decode(Question.self)
            let model = QuestionCardModel(
                question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                boxIsEmpty: { false }, layout: { .keys })
            let window = await FieldTypingTests.KeyWindow.showing(
                VStack {
                    QuestionCard(
                        model: model, question: question, room: 400,
                        diffs: { Array(repeating: change, count: files) })
                    Spacer(minLength: 0)
                }
                .environment(actions).environment(\.scrollAnimates, false), size: CGSize(width: 375, height: 700))
            let scroll = try #require(window.contentView.flatMap(Self.scroll))
            #expect(model.overflows)
            #expect(
                (scroll.documentView?.frame.width ?? .infinity) <= scroll.contentView.bounds.width, "nothing sideways")
            let end = try await scrollToEnd(model, in: scroll, limit: 30 * files)
            #expect(end > CGFloat(800 * files) && abs(scroll.contentView.bounds.minY - end) < 2)
        }

        /// Animation is off. Wait for each key to move the viewport before the next; don't issue another
        /// screenful of keys once it reaches the bottom. A missing document or a stuck scroll is a failure.
        private func scrollToEnd(_ model: QuestionCardModel, in scroll: NSScrollView, limit: Int) async throws
            -> CGFloat
        {
            let document = try #require(scroll.documentView)
            func bottom() -> CGFloat { document.frame.height - scroll.contentView.bounds.height }
            try #require(bottom() > scroll.contentView.bounds.minY + 2)
            for _ in 0..<limit {
                let before = scroll.contentView.bounds.minY
                model.press(.scroll(1))
                let deadline = ContinuousClock.now + .seconds(2)
                var passes = 0
                repeat {
                    passes += 1
                    try await Task.sleep(for: .milliseconds(5))
                    scroll.window?.contentView?.layoutSubtreeIfNeeded()
                } while scroll.contentView.bounds.minY <= before && (passes < 8 || ContinuousClock.now < deadline)
                try #require(scroll.contentView.bounds.minY > before, "stuck at \(before) of \(bottom())")
                // SwiftUI receives the new geometry after the clip view moves.
                scroll.window?.contentView?.layoutSubtreeIfNeeded()
                await Task.yield()
                if abs(scroll.contentView.bounds.minY - bottom()) < 2 { break }
            }
            return bottom()
        }

        private final class Sized { var height: CGFloat = 0 }

        private static func scroll(in view: NSView) -> NSScrollView? {
            if let scroll = view as? NSScrollView { return scroll }
            return view.subviews.lazy.compactMap(scroll).first
        }
    }

    extension FieldTypingTests {
        /// The question's card over a real prompt box: where the caret goes as the keys move between them.
        @MainActor @Suite struct QuestionAndPrompt {
            /// A text that comes filled in keeps it: the caret goes after it, so the first key adds to it.
            @Test func aFilledInTextOpensWithTheCaretAtItsEnd() async throws {
                let actions = handler()
                let question = try JSON.object([
                    "id": .string("e"), "class": .string("input"), "title": .string("Any rules?"),
                    "asker": .object(["kind": .string("extension")]), "waiting": .integer(0),
                    "fields": .array([
                        .object([
                            "id": .string("text"), "label": .string(""), "kind": .string("text"),
                            "value": .string("- one\n- two"), "multiline": .bool(true), "required": .bool(false),
                        ])
                    ]),
                    "answers": .array([.object(["label": .string("Send"), "answer": .string("send")])]),
                ]).decode(Question.self)
                let model = QuestionCardModel(
                    question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                    boxIsEmpty: { true }, layout: { .keys })
                let window = await KeyWindow.showing(
                    QuestionCard(model: model, question: question, room: 500, diffs: { throw CancellationError() })
                        .environment(actions), size: CGSize(width: 600, height: 500))
                let editor = try #require(window.firstResponder as? NSTextView)
                #expect(editor.selectedRange() == NSRange(location: 11, length: 0))
                editor.insertText("!", replacementRange: editor.selectedRange())
                await window.settle()
                #expect(model.open.text(.field("text")) == "- one\n- two!")
            }

            /// Real key presses, through the window's key monitor: \u{21E7}\u{21A9} breaks the line of a text in a question, and
            /// \u{2303}C says no from inside it.
            @Test func keysPressedInAQuestionsText() async throws {
                let actions = handler()
                let question = try JSON.object([
                    "id": .string("k"), "class": .string("input"), "title": .string("Any rules?"),
                    "asker": .object(["kind": .string("extension")]), "waiting": .integer(0),
                    "fields": .array([
                        .object([
                            "id": .string("text"), "label": .string(""), "kind": .string("text"),
                            "value": .string("one"), "multiline": .bool(true), "required": .bool(false),
                        ])
                    ]),
                    "answers": .array([
                        .object(["label": .string("Send"), "answer": .string("send")]),
                        .object(["label": .string("Dismiss"), "answer": .string("dismiss")]),
                    ]),
                ]).decode(Question.self)
                let model = QuestionCardModel(
                    question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                    boxIsEmpty: { true }, layout: { .keys })
                let window = await KeyWindow.showing(
                    QuestionCard(model: model, question: question, room: 500, diffs: { throw CancellationError() })
                        .keyDispatch(actions).environment(actions), size: CGSize(width: 600, height: 500))
                try await Task.sleep(for: QuestionCardModel.settling)
                func press(_ text: String, code: UInt16, _ modifiers: NSEvent.ModifierFlags) throws {
                    NSApplication.shared.sendEvent(
                        try #require(
                            NSEvent.keyEvent(
                                with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
                                windowNumber: window.windowNumber, context: nil, characters: text,
                                charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)))
                }
                try press("\r", code: 36, .shift)
                await window.settle()
                #expect(model.open.text(.field("text")) == "one\n")
                #expect(!model.isSending)
                // Looked at right away: with no host, the answer fails a moment later.
                try press("c", code: 8, .control)
                #expect(model.isSending)
            }

            /// A sign-in over the prompt box, answered with real ↩ presses: each one on the page's row opens the page.
            @Test func returnOnThePageOpensIt() async throws {
                let actions = handler()
                let draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                // Not a web address, so nothing opens here.
                let question = try JSON.object([
                    "id": .string("p"), "class": .string("input"), "title": .string("Sign in"),
                    "asker": .object(["kind": .string("extension")]), "waiting": .integer(0),
                    "link": .string("test:page"),
                    "fields": .array([
                        .object([
                            "id": .string("value"), "label": .string(""), "kind": .string("text"),
                            "value": .string(""), "multiline": .bool(false), "required": .bool(false),
                        ])
                    ]),
                    "answers": .array([
                        .object(["label": .string("Send"), "answer": .string("send")]),
                        .object(["label": .string("Dismiss"), "answer": .string("dismiss")]),
                    ]),
                ]).decode(Question.self)
                let model = QuestionCardModel(
                    question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                    boxIsEmpty: { true }, layout: { .keys })
                let window = await KeyWindow.showing(
                    VStack {
                        QuestionCard(model: model, question: question, room: 500, diffs: { throw CancellationError() })
                        PromptBox(
                            store: actions.store, place: .session(7), draft: draft,
                            images: DraftImages(store: actions.store, draft: draft), placeholder: "Message",
                            send: .live(
                                working: true, send: { _, _ in }, stop: {}, editing: nil, editLast: nil),
                            settings: .testing)
                    }
                    .keyDispatch(actions).environment(actions), size: CGSize(width: 600, height: 700))
                try await Task.sleep(for: QuestionCardModel.settling)
                await window.settle()
                func pressReturn() throws {
                    NSApplication.shared.sendEvent(
                        try #require(
                            NSEvent.keyEvent(
                                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                windowNumber: window.windowNumber, context: nil, characters: "\r",
                                charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)))
                }
                #expect(model.open.highlighted == .link, "the field doesn't take the caret as the card appears")
                #expect(model.field == nil)
                try pressReturn()
                #expect(!model.isSending)
                await window.settle()
                #expect(model.open.highlighted == .field("value"), "on to what's pasted back")
                model.press(.field(-1))
                await window.settle()
                #expect(model.open.highlighted == .link)
                try pressReturn()
                #expect(!model.isSending, "opened again, not sent")
            }

            @Test func theCaretFollowsTheKeys() async throws {
                let actions = handler()
                let draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                let question = try QuestionCardTests.command()
                let model = QuestionCardModel(
                    question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                    boxIsEmpty: { false }, layout: { .keys })
                var sent: [MessageText] = []
                let window = await KeyWindow.showing(
                    VStack {
                        QuestionCard(model: model, question: question, room: 500, diffs: { throw CancellationError() })
                        PromptBox(
                            store: actions.store, place: .session(7), draft: draft,
                            images: DraftImages(store: actions.store, draft: draft), placeholder: "Message",
                            send: .live(
                                working: true, send: { _, text in sent.append(text) }, stop: {}, editing: nil,
                                editLast: nil),
                            settings: .testing)
                    }
                    .environment(actions), size: CGSize(width: 600, height: 700))
                try await Task.sleep(for: QuestionCardModel.settling)
                actions.focused = .prompt
                func editing() -> NSTextView? { window.firstResponder as? NSTextView }
                #expect(editing() != nil, "the box has the caret as the question appears")
                editing()?.insertText("half", replacementRange: NSRange(location: 0, length: 0))
                await window.settle()

                #expect(actions.press(KeyChord(.tab)) == .run(.answerQuestion))
                await window.settle()
                #expect(editing() == nil, "typing reaches nothing")
                #expect(actions.press(KeyChord(.digit5)) == .run(.chooseQuestionRow5))
                await window.settle()
                try #require(editing()).insertText("not yet", replacementRange: NSRange(location: 0, length: 0))
                await window.settle()
                #expect(model.open.text(.reason) == "not yet", "the caret is in the reason")

                #expect(actions.press(KeyChord(.return, [.shift])) == .run(.insertNewline))
                await window.settle()
                #expect(!model.isSending, "\u{21E7}\u{21A9} doesn't send")
                #expect(model.open.text(.reason) == "not yet\n", "it breaks the line")

                // As a click in the box does.
                actions.returnToPrompt()
                await window.settle()
                #expect(editing()?.string == "half", "back in the box, its text kept")
                _ = actions.press(KeyChord(.tab))
                await window.settle()
                #expect(editing()?.string.hasPrefix("not yet") == true, "and the reason's")
                #expect(sent.isEmpty)
            }
        }
    }
#endif
