#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    extension FieldTypingTests {
        /// A question over an empty prompt box keeps the keys it took, whenever it comes: only a click in the box takes
        /// them back.
        @MainActor @Suite struct QuestionFocus {
            /// The question that's asked, as the session's state has it.
            @Observable final class Asked {
                var question: Question?
                /// A picker's field over the screen, focused.
                var searching = false
                @ObservationIgnored var cards: [String: QuestionCardModel] = [:]
            }

            /// The card over the box, as `ConversationView` has them.
            struct Screen: View {
                let actions: ActionHandler
                let asked: Asked
                let draft: PromptDraft
                @FocusState private var searchFocused: Bool

                private var place: QuestionPlace { QuestionPlace(session: 7, modal: nil) }

                var body: some View {
                    VStack {
                        if asked.searching {
                            TextField("Search", text: .constant("")).focused($searchFocused)
                                .onAppear { searchFocused = true }
                        }
                        if let question = asked.question {
                            QuestionCard(
                                model: model(question), question: question, room: 400,
                                diffs: { throw CancellationError() }
                            )
                            .id(question.id)
                        }
                        PromptBox(
                            store: actions.store, place: .session(7), draft: draft,
                            images: DraftImages(store: actions.store, draft: draft), placeholder: "Message",
                            send: .live(working: true, send: { _, _ in }, stop: {}, editing: nil, editLast: nil),
                            settings: .testing)
                    }
                    .onChange(of: asked.question == nil) { _, none in
                        if none { actions.noQuestion(at: place) }
                    }
                    .environment(actions)
                }

                private func model(_ question: Question) -> QuestionCardModel {
                    if let card = asked.cards[question.id] { return card }
                    let card = QuestionCardModel(
                        question, at: place, store: actions.store, actions: actions,
                        boxIsEmpty: { [draft] in draft.text.isEmpty }, layout: { .keys })
                    asked.cards[question.id] = card
                    return card
                }
            }

            private func showing(_ actions: ActionHandler, _ asked: Asked) async -> KeyWindow {
                let draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                return await KeyWindow.showing(
                    Screen(actions: actions, asked: asked, draft: draft), size: CGSize(width: 600, height: 700))
            }

            /// A delayed focus request stealing the keys is the failure under test. Keep observing even
            /// after the right field first gets them.
            private func observeFocus(_ window: KeyWindow) async {
                for _ in 0..<8 {
                    window.contentView?.layoutSubtreeIfNeeded()
                    try? await Task.sleep(for: .milliseconds(20))
                }
            }

            /// A question that comes right after the last one was answered, while the box is taking its focus back.
            @Test(arguments: 0..<12) func aQuestionRightAfterAnotherKeepsTheKeys(turns: Int) async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                #expect(window.firstResponder is NSTextView, "the box has the caret")
                asked.question = try QuestionCardTests.command(id: "a")
                await observeFocus(window)
                #expect(asked.cards["a"]?.hasKeys == true)
                asked.question = nil
                try await Task.sleep(for: .microseconds(turns * 1500))
                asked.question = try QuestionCardTests.command(id: "b")
                await observeFocus(window)
                #expect(asked.cards["b"]?.hasKeys == true)
                #expect(!(window.firstResponder is NSTextView), "and the box has no caret")
            }

            /// A question that comes just after its session's screen, while the box is taking the focus.
            @Test(arguments: 0..<12) func aQuestionJustAfterItsScreenKeepsTheKeys(turns: Int) async throws {
                let actions = handler()
                let asked = Asked()
                let draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                let host = NSHostingView(rootView: Screen(actions: actions, asked: asked, draft: draft))
                host.frame = CGRect(x: 0, y: 0, width: 600, height: 700)
                let window = KeyWindow(contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
                window.isReleasedWhenClosed = false
                window.contentView = host
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .microseconds(turns * 1500))
                asked.question = try QuestionCardTests.command(id: "a")
                await observeFocus(window)
                #expect(asked.cards["a"]?.hasKeys == true)
                #expect(!(window.firstResponder is NSTextView))
            }

            /// The window gives its field the focus on its own, as it does when it becomes the key window again.
            @Test func aFocusNobodyAskedForLeavesTheKeys() async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                asked.question = try QuestionCardTests.command(id: "a")
                await observeFocus(window)
                let text = try #require(window.promptText)
                window.makeFirstResponder(text)
                await observeFocus(window)
                #expect(asked.cards["a"]?.hasKeys == true)
                #expect(!(window.firstResponder is NSTextView))
            }

            /// A session opened from a picker: its question comes as the picker's focused field goes.
            @Test(arguments: [false, true]) func aQuestionKeepsTheKeysAsAPickerCloses(before: Bool) async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                let picker = UUID()
                actions.modals.push(picker) {}
                asked.searching = true
                await observeFocus(window)
                #expect(window.firstResponder is NSTextView, "the picker's field")
                if before {
                    asked.question = try QuestionCardTests.command(id: "a")
                    await observeFocus(window)
                } else {
                    asked.question = try QuestionCardTests.command(id: "a")
                }
                asked.searching = false
                actions.modals.remove(picker)
                await observeFocus(window)
                #expect(asked.cards["a"]?.hasKeys == true)
                #expect(!(window.firstResponder is NSTextView))
            }

            /// A click in the box gives it the keys, and the caret. Beside its text: a text view tracks the mouse in a loop
            /// of its own.
            @Test func aClickInTheBoxTakesTheKeys() async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                asked.question = try QuestionCardTests.command(id: "a")
                await observeFocus(window)
                #expect(asked.cards["a"]?.hasKeys == true)
                let text = try #require(window.promptText)
                let point = text.convert(CGPoint(x: text.bounds.midX, y: text.bounds.midY), to: nil)
                    .applying(CGAffineTransform(translationX: 0, y: -28))
                func event(_ type: NSEvent.EventType) throws -> NSEvent {
                    try #require(
                        NSEvent.mouseEvent(
                            with: type, location: point, modifierFlags: [],
                            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                            context: nil, eventNumber: 0, clickCount: 1, pressure: type == .leftMouseDown ? 1 : 0))
                }
                NSApplication.shared.sendEvent(try event(.leftMouseDown))
                NSApplication.shared.sendEvent(try event(.leftMouseUp))
                await observeFocus(window)
                #expect(asked.cards["a"]?.hasKeys == false)
                #expect(window.firstResponder is NSTextView)
            }
        }
    }
#endif
