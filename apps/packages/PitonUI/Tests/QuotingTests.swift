#if os(macOS)
    import AppKit
    import PitonBenchFixture
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// A prompt box's text in a window, and how the window reaches it.
    @MainActor
    final class LinkedBox {
        let link = PromptBoxLink()
        let editor = PromptEditor()
        let window = FieldTypingTests.KeyWindow(
            contentRect: CGRect(x: 0, y: 0, width: 400, height: 200), styleMask: [.titled], backing: .buffered,
            defer: false)
        var text: PromptTextView { editor.view }

        init(_ string: String = "", in modal: UUID? = nil) {
            window.isReleasedWhenClosed = false
            window.contentView = editor.scroll
            let theme = Theme(Theme.builtIn, appearance: .dark)
            text.show(MessageText(string), style: PromptTextStyle(theme: theme, state: .enabled))
            link.editor = editor
            link.modal = modal
            link.enabled = true
        }
    }

    extension FieldTypingTests {
        /// Selected text of a conversation as a quote in a prompt box.
        @MainActor @Suite struct Quoting {
            private static let quote = Quote([.text("said")])!

            // MARK: In the box

            /// On lines of its own after the caret, with an empty line after it, and before it unless it's the first.
            @Test(arguments: [
                ("", 0, "> said\n\n"), ("Hi", 2, "Hi\n\n> said\n\n"), ("Hi\n", 3, "Hi\n\n> said\n\n"),
                ("Hi\n\n", 4, "Hi\n\n> said\n\n"), ("\n", 1, "\n> said\n\n"),
                ("one two", 4, "one \n\n> said\n\ntwo"),
            ])
            func itStartsItsOwnLine(before: String, caret: Int, after: String) {
                let box = LinkedBox(before)
                box.text.setSelectedRange(NSRange(location: caret, length: 0))
                box.link.insert(Self.quote)
                #expect(box.text.string == after)
                let typed = (after as NSString).range(of: "> said\n\n")
                #expect(box.text.selectedRange() == NSRange(location: NSMaxRange(typed), length: 0))
                #expect(box.window.firstResponder === box.text)
            }

            @Test func itReplacesNothingAndIsUndoneAlone() async {
                let box = LinkedBox()
                box.text.insertText("keep this", replacementRange: box.text.selectedRange())
                // Changes of one event are undone together.
                await box.window.settle()
                box.text.setSelectedRange(NSRange(location: 0, length: 4))
                box.link.insert(Self.quote)
                #expect(box.text.string == "keep\n\n> said\n\n this")
                box.text.undoManager?.undo()
                #expect(box.text.string == "keep this")
            }

            // MARK: Which box

            @Test func theConversationsOwnBoxGetsIt() throws {
                let actions = handler()
                let window = LinkedBox()
                actions.register(box: window.link)
                let modal = UUID()
                let panel = LinkedBox(in: modal)
                actions.float(.session(8))
                actions.floatingModal = modal
                actions.modals.push(modal) {}
                actions.register(box: panel.link)
                #expect(actions.canQuote)
                actions.quote(Self.quote)
                #expect(panel.text.string == "> said\n\n" && window.text.string.isEmpty)
                #expect(actions.floating == .session(8), "the panel stays")
            }

            @Test func onlyReadInThePanelItGoesToTheWindows() {
                let actions = handler()
                let window = LinkedBox("Hi")
                actions.register(box: window.link)
                actions.focus(.sidebar)
                let modal = UUID()
                actions.float(.session(8))
                actions.floatingModal = modal
                actions.modals.push(modal) {}
                #expect(actions.canQuote)
                actions.quote(Self.quote)
                #expect(window.text.string == "Hi\n\n> said\n\n")
                #expect(actions.floating == nil && actions.focusedArea(in: nil) == .prompt)
            }

            @Test func withoutABoxItIsntOffered() {
                let actions = handler()
                #expect(!actions.canQuote)
                let window = LinkedBox()
                actions.register(box: window.link)
                #expect(actions.canQuote)
                window.link.enabled = false
                #expect(!actions.canQuote, "it takes no input")
                window.link.enabled = true
                actions.inspector = SessionInspector(
                    session: 7, subject: .diagram(MarkdownDiagram(source: "a"), .drawing))
                #expect(!actions.canQuote, "the Inspector stays over it")
                actions.inspector = nil
                actions.modals.push(UUID()) {}
                #expect(!actions.canQuote, "a dialog is in front")
                window.window.contentView = nil
                #expect(!window.link.takesQuotes, "off screen")
            }

            // MARK: From a conversation

            private struct Screen: View {
                let actions: ActionHandler
                let viewer = ImageViewerModel()

                var body: some View {
                    SessionView(store: actions.store, session: 7, chrome: .none)
                        .windowOverlays(store: actions.store, isFront: true)
                        .environment(viewer).environment(actions)
                        .environment(\.theme, Theme(Theme.builtIn, appearance: .dark))
                }
            }

            private func texts(_ view: NSView) -> [TextKitView] {
                ((view as? TextKitView).map { [$0] } ?? []) + view.subviews.flatMap(texts)
            }

            private func showing(_ message: String) async throws -> (KeyWindow, ActionHandler) {
                let actions = handler()
                actions.store.sessions = [try liveSession(.idle)]
                let snapshot = LongConversation.snapshot(
                    session: 7, seq: 0,
                    items: [
                        LongConversation.user(id: 1, text: "Go"),
                        LongConversation.assistant(id: 2, text: message, calls: [], streaming: false),
                    ], hasMore: false, title: "Fix login", status: .idle)
                var model = SessionModel(session: 7)
                try model.apply(try JSONDecoder().decode(Snapshot.self, from: JSONEncoder().encode(snapshot)))
                actions.store.models[7] = model
                actions.select(7)
                let window = await KeyWindow.showing(Screen(actions: actions), size: CGSize(width: 800, height: 700))
                await window.settle()
                return (window, actions)
            }

            /// Code stays code: inside a line, a block the selection crosses, and lines selected in one.
            @Test func aSelectionKeepsItsCode() async throws {
                let (window, _) = try await showing(
                    "Run `mise run` now.\n\n```swift\nlet a = 1\nlet b = 2\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |")
                let content = try #require(window.contentView)
                let message = try #require(texts(content).first { $0.string.hasPrefix("Run mise") })
                #expect(message.selectionQuoting == nil, "nothing is selected")
                message.setSelectedRange(NSRange(location: 0, length: (message.string as NSString).length))
                #expect(window.firstResponder === message)
                message.quoteSelection()
                await window.settle()
                let box = try #require(window.promptText)
                #expect(
                    box.string
                        == "> Run `mise run` now.\n> ```swift\n> let a = 1\n> let b = 2\n> ```\n> A\tB\n> 1\t2\n\n")
                #expect(window.firstResponder === box && message.selectedRange().length == 0)

                box.insertText("", replacementRange: NSRange(location: 0, length: (box.string as NSString).length))
                let code = try #require(texts(content).first { $0.string.hasPrefix("let a") })
                code.setSelectedRange(NSRange(location: 4, length: 5))
                code.quoteSelection()
                #expect(box.string == "> `a = 1`\n\n")
                code.setSelectedRange(NSRange(location: 0, length: (code.string as NSString).length))
                code.quoteSelection()
                #expect(box.string == "> `a = 1`\n\n> ```swift\n> let a = 1\n> let b = 2\n> ```\n\n")
            }

            /// The right-click menu has it first, for selected text only.
            @Test func theMenuOffersIt() async throws {
                let (window, actions) = try await showing("Some words here")
                let content = try #require(window.contentView)
                let message = try #require(texts(content).first { $0.string == "Some words here" })
                message.setSelectedRange(NSRange(location: 0, length: 4))
                let place = message.convert(CGPoint(x: 10, y: 8), to: nil)
                let click = try #require(
                    NSEvent.mouseEvent(
                        with: .rightMouseDown, location: place, modifierFlags: [], timestamp: 0,
                        windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
                let item = try #require(message.menu(for: click)?.items.first)
                #expect(item.title == "Quote" && item.action == #selector(TextKitView.quoteSelection))
                #expect(message.validateUserInterfaceItem(item))
                #expect(actions.canQuote)
                actions.inspector = SessionInspector(
                    session: 7, subject: .diagram(MarkdownDiagram(source: "a"), .drawing))
                #expect(message.menu(for: click)?.items.first?.title != "Quote")
            }
        }
    }
#endif
