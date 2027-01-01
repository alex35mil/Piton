#if os(macOS)
    import AppKit
    @testable import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    extension FieldTypingTests {
        /// A prompt box opened over the whole window, and put back.
        @MainActor @Suite struct ExpandedPrompts {
            @MainActor @Observable final class Box {
                var state = PromptState.enabled
                var working = false
                var shown = true
                var firstPrompt = false
                var editing = false
                var sent: [MessageText] = []
                var cancelled = 0
                let actions: ActionHandler
                let draft: PromptDraft
                let images: DraftImages

                init(_ text: MessageText = "", images attached: [DraftImage] = []) {
                    actions = handler()
                    draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                    draft.edit(text)
                    images = DraftImages(store: actions.store, draft: draft, attached: attached)
                }

                var send: PromptSend {
                    if firstPrompt { return .first { self.sent.append($0) } }
                    return .live(
                        working: working, send: { _, text in self.sent.append(text) }, stop: {},
                        editing: editing ? QueueEditing(lane: .steer) { self.cancelled += 1 } : nil, editLast: nil)
                }
            }

            struct Screen: View {
                let box: Box
                @State private var viewer = ImageViewerModel()

                var body: some View {
                    VStack {
                        Spacer(minLength: 0)
                        if box.shown {
                            PromptBox(
                                store: box.actions.store, place: .session(7), draft: box.draft, images: box.images,
                                placeholder: "Message", state: box.state, send: box.send,
                                settings: .testing)
                        }
                    }
                    .windowOverlays(store: box.actions.store, isFront: true)
                    .environment(viewer)
                    .keyDispatch(box.actions).environment(box.actions)
                }
            }

            private static let toggle = KeyChord(.return, [.shift, .command])
            private static let long = (1...200).map { "line \($0)" }.joined(separator: "\n")

            private func showing(_ box: Box) async throws -> (KeyWindow, PromptTextView) {
                let window = await KeyWindow.showing(Screen(box: box), size: CGSize(width: 1200, height: 700))
                return (window, try #require(window.promptText))
            }

            private func toggle(_ box: Box, _ window: KeyWindow) async {
                #expect(box.actions.press(Self.toggle) == .run(.toggleFullWindowPrompt))
                await window.settle()
            }

            /// Leaves only `window` with a focused box: the windows other tests left say they're key too. SwiftUI tells the
            /// keymap of the focus a moment later.
            private func focus(_ window: KeyWindow, _ actions: ActionHandler) async throws {
                for other in NSApp.windows where other !== window { other.makeFirstResponder(nil) }
                let text = try #require(window.promptText)
                for _ in 0..<50 where window.firstResponder !== text || actions.focused != .prompt {
                    window.makeFirstResponder(text)
                    await window.settle()
                }
                #expect(actions.focused == .prompt)
            }

            /// A key pressed in `window`, through the app's own monitors.
            private func press(
                _ text: String, code: UInt16, _ modifiers: NSEvent.ModifierFlags = [], in window: KeyWindow
            ) async throws {
                NSApplication.shared.sendEvent(
                    try #require(
                        NSEvent.keyEvent(
                            with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
                            windowNumber: window.windowNumber, context: nil, characters: text,
                            charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)))
                await window.settle()
            }

            /// Whether the caret's line is inside what the text shows.
            private func showsCaret(_ text: PromptTextView) throws -> Bool {
                let window = try #require(text.window)
                let clip = try #require(text.enclosingScrollView?.contentView)
                let screen = text.firstRect(forCharacterRange: text.selectedRange(), actualRange: nil)
                let caret = text.convert(window.convertFromScreen(screen), from: nil)
                return caret.height > 0 && caret.minY >= clip.bounds.minY - 1 && caret.maxY <= clip.bounds.maxY + 1
            }

            /// The first character of the line at the top of what the text shows.
            private func top(_ text: PromptTextView) throws -> Int {
                let clip = try #require(text.enclosingScrollView?.contentView)
                return text.characterIndexForInsertion(at: CGPoint(x: 4, y: clip.bounds.minY + 4))
            }

            /// The same text view: its caret, selection, undo history, chips, and focus.
            @Test func itsTheSameTextInBothPlaces() async throws {
                let box = Box("see ")
                let (window, text) = try await showing(box)
                let small = try #require(text.enclosingScrollView).frame.height
                let file = Reference.file(path: "Sources/a.swift")
                text.insert(MessageText([.reference(file)]))
                text.breakUndoCoalescing()
                text.setSelectedRange(NSRange(location: 1, length: 3))
                await toggle(box, window)
                #expect(box.actions.expandedPrompt != nil)
                #expect(window.promptText === text && window.firstResponder === text)
                #expect(text.selectedRange() == NSRange(location: 1, length: 3))
                #expect(text.textStorage?.length == 5, "the chip is still one character")
                #expect(try #require(text.enclosingScrollView).frame.height > 400)
                #expect(text.frame.width < 1000, "a readable width in a wide window")

                text.setSelectedRange(NSRange(location: 5, length: 0))
                text.insertText(" now", replacementRange: text.selectedRange())
                let now = MessageText([.text("see "), .reference(file), .text(" now")])
                #expect(box.draft.text == now)
                await toggle(box, window)
                #expect(box.actions.expandedPrompt == nil)
                #expect(window.promptText === text && window.firstResponder === text)
                #expect(text.selectedRange() == NSRange(location: 9, length: 0))
                #expect(text.enclosingScrollView?.frame.height == small)
                #expect(box.draft.text == now)
                while text.undoManager?.canUndo == true { text.undoManager?.undo() }
                #expect(box.draft.text == "see ", "what was done in both places is undone in one")
                #expect(text.undoManager?.canRedo == true)
            }

            /// Past half of the text, and at its end, which its last lines stay in view of.
            @Test func aTextScrolledAwayFromItsCaretKeepsItsTopLine() async throws {
                let box = Box(MessageText(Self.long))
                let (window, text) = try await showing(box)
                text.scrolled()
                text.scroll(CGPoint(x: 0, y: 1000))
                let before = try top(text)
                #expect(before > 0)
                await toggle(box, window)
                #expect(try top(text) == before)
                await toggle(box, window)
                #expect(try top(text) == before)

                let clip = try #require(text.enclosingScrollView?.contentView)
                text.scrolled()
                text.scroll(CGPoint(x: 0, y: text.frame.height - clip.bounds.height))
                let last = try top(text)
                for _ in 1...2 {
                    await toggle(box, window)
                    #expect(clip.bounds.maxY <= text.frame.height + 0.5, "nothing past the end")
                    #expect(clip.bounds.minY <= text.frame.height - clip.bounds.height + 0.5)
                }
                #expect(try top(text) == last)
            }

            /// Scrolled to and then clicked in, the text keeps the caret in view, not the line that was at the top.
            @Test func aCaretPlacedAfterScrollingStaysInView() async throws {
                let box = Box(MessageText(Self.long))
                let (window, text) = try await showing(box)
                await toggle(box, window)
                text.scrolled()
                text.scroll(CGPoint(x: 0, y: 1000))
                let clip = try #require(text.enclosingScrollView?.contentView)
                let low = text.characterIndexForInsertion(at: CGPoint(x: 4, y: clip.bounds.maxY - 30))
                text.setSelectedRange(NSRange(location: low, length: 0))
                #expect(try showsCaret(text))
                await toggle(box, window)
                #expect(try showsCaret(text) && text.selectedRange().location == low)
                await toggle(box, window)
                #expect(try showsCaret(text))

                // A kept line is let go as the caret moves into view.
                text.scrolled()
                text.scroll(.zero)
                await toggle(box, window)
                #expect(try top(text) == 0)
                text.setSelectedRange(NSRange(location: 3, length: 0))
                await toggle(box, window)
                #expect(try showsCaret(text))
            }

            /// Real presses: an image selection has Esc first, then the expanded prompt, then the edit.
            @Test func escapeGoesInOrder() async throws {
                let box = Box("draft", images: [DraftImage(id: "a", mimeType: "image/png", size: 1)])
                box.editing = true
                let (window, _) = try await showing(box)
                try await focus(window, box.actions)
                try await press("\r", code: 36, [.shift, .command], in: window)
                #expect(box.actions.expandedPrompt != nil)
                box.actions.perform(.selectImages)
                await window.settle()
                try await press("\u{1B}", code: 53, in: window)
                #expect(box.actions.expandedPrompt != nil, "the selection's")
                try await press("\u{1B}", code: 53, in: window)
                #expect(box.actions.expandedPrompt == nil && box.cancelled == 0)
                try await press("\u{1B}", code: 53, in: window)
                #expect(box.cancelled == 1)
            }

            /// Real presses: an open `/` list has Esc and ⌘W before the expanded prompt, in it as in the screen.
            @Test(arguments: [("\u{1B}", UInt16(53), NSEvent.ModifierFlags()), ("w", 13, .command)])
            func anOpenListClosesFirst(key: String, code: UInt16, modifiers: NSEvent.ModifierFlags) async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                try await focus(window, box.actions)
                await toggle(box, window)
                text.insertText("/", replacementRange: text.selectedRange())
                await window.settle()
                #expect(box.actions.promptSuggestions != nil)
                try await press(key, code: code, modifiers, in: window)
                #expect(box.actions.promptSuggestions == nil && box.actions.expandedPrompt != nil)
                text.insertText("", replacementRange: NSRange(location: 0, length: 1))
                text.insertText("/", replacementRange: text.selectedRange())
                await window.settle()
                #expect(box.actions.promptSuggestions != nil, "another one is started")
                await toggle(box, window)
                #expect(box.actions.promptSuggestions == nil && box.draft.text == "/", "it closes as the box moves")
                text.insertText("t", replacementRange: text.selectedRange())
                await window.settle()
                #expect(box.actions.promptSuggestions != nil, "and opens in the screen as it's typed on")
            }

            /// The floating panel's box covers the window, and goes back in the panel, which stays.
            @Test(arguments: [("\u{1B}", UInt16(53), NSEvent.ModifierFlags()), ("w", 13, .command)])
            func fromTheFloatingPanelItGoesBackThere(text: String, code: UInt16, modifiers: NSEvent.ModifierFlags)
                async throws
            {
                struct Panel: View {
                    let actions: ActionHandler
                    @State private var viewer = ImageViewerModel()

                    var body: some View {
                        Color.clear
                            .overlay {
                                if let screen = actions.floating {
                                    FloatingPanel(store: actions.store, screen: screen, presentation: .floating)
                                }
                            }
                            .windowOverlays(store: actions.store, isFront: true)
                            .environment(viewer)
                            .keyDispatch(actions).environment(actions)
                    }
                }
                let actions = handler()
                actions.store.chats = [ChatEntry(chat: 3, subject: .app, name: "Assistant")]
                actions.float(.chat(3))
                let window = await KeyWindow.showing(Panel(actions: actions), size: CGSize(width: 1200, height: 700))
                try await focus(window, actions)
                let small = try #require(window.promptText?.enclosingScrollView).frame.height
                try await press("\r", code: 36, [.shift, .command], in: window)
                #expect(actions.expandedPrompt != nil && actions.floating == .chat(3), "not opened in the window")
                #expect(try #require(window.promptText?.enclosingScrollView).frame.height > 400)
                try await press(text, code: code, modifiers, in: window)
                #expect(actions.expandedPrompt == nil && actions.floating == .chat(3))
                #expect(window.promptText?.enclosingScrollView?.frame.height == small)
                #expect(window.firstResponder === window.promptText)
                try await press(text, code: code, modifiers, in: window)
                #expect(actions.floating == nil, "the next is the panel's")
            }

            /// ⌃↩ in the floating panel's box opens the chat in the window, the draft with it: not a line break, and not ⇧⌘↩'s
            /// expanding. An expanded prompt goes back first, and an open list goes with the box.
            @Test(arguments: ["a draft", "expanded", "/"]) func controlReturnTakesThePanelToTheWindow(_ typed: String)
                async throws
            {
                struct Panel: View {
                    let actions: ActionHandler
                    @State private var viewer = ImageViewerModel()

                    var body: some View {
                        Group {
                            if case .chat(let id) = actions.selected, let chat = actions.store.chat(id) {
                                ChatView(store: actions.store, chat: chat)
                            } else {
                                Color.clear
                            }
                        }
                        .overlay {
                            if let screen = actions.floating {
                                FloatingPanel(store: actions.store, screen: screen, presentation: .floating)
                            }
                        }
                        .windowOverlays(store: actions.store, isFront: true)
                        .environment(viewer)
                        .keyDispatch(actions).environment(actions)
                    }
                }
                let actions = handler()
                actions.store.chats = [ChatEntry(chat: 3, subject: .app, name: "Assistant")]
                actions.float(.chat(3))
                let window = await KeyWindow.showing(Panel(actions: actions), size: CGSize(width: 1200, height: 700))
                try await focus(window, actions)
                let text = try #require(window.promptText)
                text.insertText(typed, replacementRange: text.selectedRange())
                await window.settle()
                switch typed {
                case "expanded":
                    try await press("\r", code: 36, [.shift, .command], in: window)
                    #expect(actions.expandedPrompt != nil)
                case "/": #expect(actions.promptSuggestions != nil)
                default: break
                }
                try await press("\r", code: 36, [.control], in: window)
                #expect(actions.floating == nil && actions.selected == .chat(3) && actions.expandedPrompt == nil)
                #expect(window.promptText?.string == typed, "the draft came along, with no line break")
                #expect(actions.store.chatDrafts[3] == MessageText(typed))
            }

            @Test func aTextThatFitsShowsFromItsTop() async throws {
                let box = Box(MessageText((1...20).map { "line \($0)" }.joined(separator: "\n")))
                let (window, text) = try await showing(box)
                #expect(try #require(text.enclosingScrollView).contentView.bounds.minY > 0)
                await toggle(box, window)
                #expect(try #require(text.enclosingScrollView).contentView.bounds.minY == 0)
            }

            /// Esc and ⌘W, before a queued message's edit has them.
            @Test func escapeOnlyPutsItBack() async throws {
                let box = Box("draft")
                box.editing = true
                let (window, _) = try await showing(box)
                await toggle(box, window)
                #expect(box.actions.shrinkPrompt())
                await window.settle()
                #expect(box.actions.expandedPrompt == nil && box.draft.text == "draft" && box.cancelled == 0)
                #expect(!box.actions.shrinkPrompt(), "the next is the edit's")
                #expect(box.actions.press(KeyChord(.escape)) == .run(.cancelEdit))
                await window.settle()
                #expect(box.cancelled == 1)
            }

            @Test(arguments: [false, true]) func sendingClosesIt(first: Bool) async throws {
                let box = Box("a long draft")
                box.firstPrompt = first
                let (window, _) = try await showing(box)
                await toggle(box, window)
                #expect(box.actions.press(KeyChord(.return)) == .run(.sendOrSteer))
                await window.settle()
                #expect(box.sent == ["a long draft"])
                #expect(box.actions.expandedPrompt == nil)
            }

            @Test func anEmptyOneStaysOpenOnReturn() async throws {
                let box = Box()
                let (window, _) = try await showing(box)
                await toggle(box, window)
                _ = box.actions.press(KeyChord(.return))
                await window.settle()
                #expect(box.sent.isEmpty && box.actions.expandedPrompt != nil)
            }

            /// What the box is given while it's expanded is what shows.
            @Test func itFollowsItsScreen() async throws {
                let box = Box("draft")
                let (window, text) = try await showing(box)
                await toggle(box, window)
                #expect(await !window.has("Steer"))
                box.working = true
                await window.settle()
                #expect(await window.has("Steer"))
                box.state = .disabled
                await window.settle()
                #expect(!text.isEditable)
                box.draft.follow("from another device")
                await window.settle()
                #expect(MessageText(text.string) == box.draft.text)
            }

            /// Where the `/` and `@` list goes beside: the caret's line as it's scrolled to.
            @Test func theCaretsLineIsWhereItShows() async throws {
                let box = Box(MessageText(Self.long))
                let (window, text) = try await showing(box)
                await toggle(box, window)
                let height = try #require(text.enclosingScrollView).frame.height
                let last = try #require(text.caretLine)
                #expect(last.lowerBound > height - 60 && last.upperBound <= height + 1, "the last line, at the bottom")
                text.setSelectedRange(NSRange(location: 0, length: 0))
                text.scroll(.zero)
                let first = try #require(text.caretLine)
                #expect(first.lowerBound < 5 && first.upperBound > 10)
            }

            /// A chip's file opens over the window as the expanded prompt is, which goes back first.
            @Test func openingAFilePutsItBack() async throws {
                let box = Box("draft")
                let (window, text) = try await showing(box)
                await toggle(box, window)
                let offer = try #require(text.actions?.references)
                offer.open(.file(path: "a.swift"))
                #expect(box.actions.expandedPrompt != nil, "nothing opens: no session is live")
                box.actions.show(.file(path: "a.swift"), of: 7)
                #expect(box.actions.expandedPrompt == nil && box.actions.inspector?.file?.path == "a.swift")
            }

            /// A chip's session does too, once there's one to show.
            @Test func openingASessionPutsItBack() async throws {
                let box = Box("draft")
                let (window, _) = try await showing(box)
                await toggle(box, window)
                box.actions.show(nil, named: "Fix login")
                #expect(box.actions.expandedPrompt != nil, "it's gone")
                box.actions.dialog = nil
                box.actions.show(
                    FoundSession(session: 9, place: .session, title: nil, project: nil), named: "Fix login")
                #expect(box.actions.expandedPrompt == nil && box.actions.selected == .session(9))
            }

            @Test func itGoesWithItsScreen() async throws {
                let box = Box("draft")
                let (window, _) = try await showing(box)
                await toggle(box, window)
                box.shown = false
                await window.settle()
                #expect(box.actions.expandedPrompt == nil && window.promptText == nil)
            }

            /// A quote goes in the box after it was expanded, as before; not while it covers the conversation.
            @Test func quotingReachesTheBoxOnceItsBack() async throws {
                let box = Box("Hi")
                let (window, text) = try await showing(box)
                let actions = box.actions
                #expect(actions.canQuote)
                await toggle(box, window)
                #expect(!actions.canQuote)
                await toggle(box, window)
                #expect(actions.canQuote)
                actions.quote(try #require(Quote([.text("said")])))
                await window.settle()
                #expect(text.string == "Hi\n\n> said\n\n" && box.draft.text == MessageText(text.string))
                #expect(window.firstResponder === text)
            }

            @Test func itsButtonOpensAndClosesIt() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                #expect(try await window.press("Expand"))
                #expect(box.actions.expandedPrompt != nil && window.firstResponder === text)
                #expect(try await window.press("Shrink"))
                #expect(box.actions.expandedPrompt == nil && window.firstResponder === text)
            }

            /// From the palette too, whose own modal is gone by the time what it runs needs the box uncovered.
            @Test func thePaletteOpensAndClosesIt() async throws {
                let box = Box("draft")
                let (window, text) = try await showing(box)
                let actions = box.actions
                for expanded in [true, false] {
                    actions.perform(.openCommandPalette)
                    await window.settle()
                    let palette = try #require(actions.activePicker?.model)
                    palette.query = "expand or shrink"
                    await window.settle()
                    #expect(palette.submit())
                    await window.settle()
                    #expect((actions.expandedPrompt != nil) == expanded && actions.palette == nil)
                    #expect(window.firstResponder === text)
                }
            }

            /// The conversation under it is hidden: its news still reaches the user (`Presence`).
            @Test func itsSessionIsntLookedAtMeanwhile() async throws {
                let store = handler().store
                store.sessions = [try liveSession(.idle)]
                let window = await KeyWindow.showing(
                    RootView(store: store, initialSession: 7), size: CGSize(width: 1200, height: 700))
                #expect(store.presence.shows == 7)
                #expect(try await window.press("Expand"))
                #expect(store.presence.shows == nil)
                #expect(try await window.press("Shrink"))
                #expect(store.presence.shows == 7)
            }

            /// The window's actions put it back and run; the prompt's own and the palette leave it.
            @Test func theWindowsActionsPutItBack() async throws {
                let box = Box("draft")
                let (window, text) = try await showing(box)
                let actions = box.actions
                await toggle(box, window)
                actions.perform(.selectImages)
                #expect(actions.expandedPrompt != nil)
                #expect(!actions.canRun(.openFloatingInWindow))
                actions.perform(.openFloatingInWindow)
                #expect(actions.expandedPrompt != nil, "what can't run changes nothing")

                actions.perform(.openCommandPalette)
                await window.settle()
                #expect(actions.palette != nil && actions.expandedPrompt != nil)
                #expect(!actions.shrinkPrompt(), "Esc is the palette's")
                actions.modals.closeTop()
                await window.settle()
                #expect(actions.expandedPrompt != nil && window.firstResponder === text)

                actions.perform(.focus(.left))
                #expect(actions.expandedPrompt == nil)
            }
        }
    }
#endif
