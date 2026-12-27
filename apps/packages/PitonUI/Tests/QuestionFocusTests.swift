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
                            store: actions.store, draft: draft,
                            images: DraftImages(store: actions.store, draft: draft), placeholder: "Message",
                            send: .live(working: true, send: { _, _ in }, abort: {}, editing: nil, editLast: nil)
                        ) { EmptyView() }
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

            /// A question that comes right after the last one was answered, while the box is taking its focus back.
            @Test(arguments: 0..<12) func aQuestionRightAfterAnotherKeepsTheKeys(turns: Int) async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                #expect(window.firstResponder is NSTextView, "the box has the caret")
                asked.question = try QuestionCardTests.command(id: "a")
                await window.settle()
                #expect(asked.cards["a"]?.hasKeys == true)
                asked.question = nil
                try await Task.sleep(for: .microseconds(turns * 1500))
                asked.question = try QuestionCardTests.command(id: "b")
                await window.settle()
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
                await window.settle()
                #expect(asked.cards["a"]?.hasKeys == true)
                #expect(!(window.firstResponder is NSTextView))
            }

            /// The window gives its field the focus on its own, as it does when it becomes the key window again.
            @Test func aFocusNobodyAskedForLeavesTheKeys() async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                asked.question = try QuestionCardTests.command(id: "a")
                await window.settle()
                let field = try #require(window.fields.first)
                window.makeFirstResponder(field)
                await window.settle()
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
                await window.settle()
                #expect(window.firstResponder is NSTextView, "the picker's field")
                if before {
                    asked.question = try QuestionCardTests.command(id: "a")
                    await window.settle()
                } else {
                    asked.question = try QuestionCardTests.command(id: "a")
                }
                asked.searching = false
                actions.modals.remove(picker)
                await window.settle()
                #expect(asked.cards["a"]?.hasKeys == true)
                #expect(!(window.firstResponder is NSTextView))
            }

            /// A click in the box gives it the keys, and the caret. Beside its text: a text field tracks the mouse in a loop
            /// of its own, which ended the test process.
            @Test func aClickInTheBoxTakesTheKeys() async throws {
                let actions = handler()
                let asked = Asked()
                let window = await showing(actions, asked)
                asked.question = try QuestionCardTests.command(id: "a")
                await window.settle()
                #expect(asked.cards["a"]?.hasKeys == true)
                let field = try #require(window.fields.first)
                let point = field.convert(CGPoint(x: field.bounds.midX, y: field.bounds.midY), to: nil)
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
                await window.settle()
                #expect(asked.cards["a"]?.hasKeys == false)
                #expect(window.firstResponder is NSTextView)
            }
        }
    }
#endif
