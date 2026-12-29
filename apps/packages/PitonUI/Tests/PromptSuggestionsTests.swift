#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    extension FieldTypingTests {
        /// What a prompt box offers after a `/` and an `@`, over the box's real text and with the window's keys.
        @MainActor @Suite struct PromptSuggesting {
            @MainActor @Observable final class Box {
                let actions = handler()
                let editor = PromptEditor()
                var text: MessageText = ""
                var sent = 0
                var active = true
                var failure: String?
                @ObservationIgnored private(set) lazy var suggestions = PromptSuggestions(
                    editor: editor,
                    source: .init(
                        commands: { [unowned self] in
                            if let failure { throw Connection.RequestError.refused(failure) }
                            return [
                                PromptCommand(name: "review", kind: .prompt), PromptCommand(name: "task", kind: .skill),
                                PromptCommand(name: "todo", kind: .skill),
                            ]
                        },
                        references: { [unowned self] in
                            ReferenceChoices(
                                files: ["README.md", "src/queue.rs", "src/session/mod.rs"], agents: agents)
                        }))
                var agents: [ListedAgent] = []

                /// The rows it shows, the selected one marked.
                var rows: [String] {
                    guard active, case .rows(let list)? = suggestions.content else { return [] }
                    return list.rows.map { $0 == list.selected ? "> " + $0.title : $0.title }
                }
            }

            struct Screen: View {
                @Bindable var box: Box
                @Environment(\.theme) private var theme

                var body: some View {
                    VStack {
                        Spacer(minLength: 0)
                        PromptText(
                            placeholder: "Message", text: $box.text, state: .enabled, height: .lines(1...5),
                            editor: box.editor,
                            actions: PromptTextActions(
                                submit: { box.sent += 1 }, attach: { _ in }, press: { _ in false },
                                caret: { change in
                                    switch change {
                                    case .typed: box.suggestions.typed()
                                    case .moved: box.suggestions.moved()
                                    }
                                }, references: box.actions.references(of: nil))
                        )
                        .modifier(PromptSuggestionsLayer(model: box.suggestions, active: box.active))
                    }
                    .promptArea()
                    .keyDispatch(box.actions).environment(box.actions)
                }
            }

            private func showing(_ box: Box) async throws -> (KeyWindow, PromptTextView) {
                let window = await KeyWindow.showing(Screen(box: box), size: CGSize(width: 500, height: 400))
                let text = try #require(window.promptText)
                #expect(text.takeFocus())
                return (window, text)
            }

            private func type(_ string: String, in text: PromptTextView, _ window: KeyWindow) async {
                for character in string {
                    text.insertText(String(character), replacementRange: text.selectedRange())
                }
                await window.settle()
            }

            /// Whether the list took the key.
            private func press(_ key: Key, _ box: Box, _ window: KeyWindow) async -> Bool {
                let took = box.actions.activeOverlayKeys?.press(KeyChord(key)) ?? false
                await window.settle()
                return took
            }

            @Test func aSlashListsTheCommandsAndReturnChoosesOne() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await type("/", in: text, window)
                #expect(box.rows == ["> /review", "/task", "/todo"])
                await type("t", in: text, window)
                #expect(box.rows == ["> /task", "/todo"])
                #expect(await press(.down, box, window))
                #expect(box.rows == ["/task", "> /todo"])
                #expect(await press(.return, box, window))
                #expect(box.text == "/todo " && text.selectedRange().location == 6)
                #expect(box.rows.isEmpty && box.actions.activeOverlayKeys == nil && box.sent == 0)
                #expect(window.firstResponder === text)
                text.undoManager?.undo()
                #expect(box.text == "/t", "choosing is a step of its own")
            }

            private static let queue = Reference.file(path: "src/queue.rs")

            /// Ranking runs off the main actor. While it's underway the previous rows can still be shown.
            private func search(
                _ string: String, _ box: Box, in text: PromptTextView, _ window: KeyWindow, expecting rows: [String]
            ) async {
                await type(string, in: text, window)
                let deadline = ContinuousClock.now + .seconds(1)
                while box.rows != rows && ContinuousClock.now < deadline {
                    try? await Task.sleep(for: .milliseconds(5))
                }
                await window.settle()
                #expect(box.rows == rows)
            }

            /// With no results, keep observing through the interval in which late rows might take the keys.
            private func noMatch(_ string: String, _ box: Box, in text: PromptTextView, _ window: KeyWindow) async {
                await type(string, in: text, window)
                for _ in 0..<100 {
                    guard case .loading? = box.suggestions.content else { break }
                    try? await Task.sleep(for: .milliseconds(5))
                }
                try? await Task.sleep(for: .milliseconds(50))
                await window.settle()
                #expect(box.suggestions.content == nil)
            }

            @Test func anAtListsTheFilesAndReturnPutsAChipInItsPlace() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await search("Fix @", box, in: text, window, expecting: ["> README.md", "queue.rs", "mod.rs"])
                await search("que", box, in: text, window, expecting: ["> queue.rs"])
                #expect(await press(.return, box, window))
                #expect(box.text == MessageText([.text("Fix "), .reference(Self.queue), .text(" ")]))
                #expect(text.selectedRange().location == 6 && box.rows.isEmpty && box.sent == 0)
                text.undoManager?.undo()
                #expect(box.text == "Fix @que", "choosing is a step of its own")
                text.undoManager?.redo()
                // Another right after it.
                await search("@mod", box, in: text, window, expecting: ["> mod.rs"])
                #expect(await press(.tab, box, window))
                #expect(box.text.plain == "Fix src/queue.rs src/session/mod.rs ")
            }

            @Test func anAtListsTheSessionsTooAndPutsTheChosenOnesChip() async throws {
                let box = Box()
                box.agents = [
                    ListedAgent(address: .session(87), kind: .session, name: "#12 Fix login", state: .working),
                    ListedAgent(address: .chat(4), kind: .parentChat, name: "Offline", state: .stopped),
                ]
                let (window, text) = try await showing(box)
                await search(
                    "Ask @", box, in: text, window,
                    expecting: ["> #12 Fix login", "README.md", "queue.rs", "mod.rs", "Offline"])
                await search("login", box, in: text, window, expecting: ["> #12 Fix login"])
                #expect(await press(.return, box, window))
                let login = Reference.agent(.session(87), name: "#12 Fix login")
                #expect(box.text == MessageText([.text("Ask "), .reference(login), .text(" ")]))
                #expect(box.text.plain == "Ask #12 Fix login ")
            }

            /// Pressed before the files are ranked, ↩ waits for what was typed, not taking an earlier row nor sending.
            @Test func aReturnBeforeTheRankingChoosesFromItsResult() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await search("@", box, in: text, window, expecting: ["> README.md", "queue.rs", "mod.rs"])
                for character in "que" { text.insertText(String(character), replacementRange: text.selectedRange()) }
                #expect(box.suggestions.press(KeyChord(.return)))
                for _ in 0..<200 where box.text == "@que" { try? await Task.sleep(for: .milliseconds(5)) }
                #expect(box.text == MessageText([.reference(Self.queue), .text(" ")]) && box.sent == 0)
            }

            @Test func anAddressOrNoMatchLeavesTheKeys() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await noMatch("me@que", box, in: text, window)
                #expect(box.actions.activeOverlayKeys == nil)
                await noMatch(" @zzz", box, in: text, window)
                #expect(box.actions.activeOverlayKeys == nil)
                await noMatch("z", box, in: text, window)
            }

            @Test func itCompletesInFrontOfAWrittenMessage() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await type("Fix login", in: text, window)
                text.setSelectedRange(NSRange(location: 0, length: 0))
                await type("/ta", in: text, window)
                #expect(box.rows == ["> /task"])
                #expect(await press(.tab, box, window))
                #expect(box.text == "/task Fix login" && text.selectedRange().location == 6)
                // Back in the name: a caret moved there opens nothing.
                text.setSelectedRange(NSRange(location: 3, length: 0))
                await window.settle()
                #expect(box.rows.isEmpty)
            }

            /// ⌘W closes the list, not the window it's in.
            @Test(arguments: [KeyChord(.escape), KeyChord(.w, [.command])])
            func itClosesUntilAnotherSlash(closing: KeyChord) async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await type("/", in: text, window)
                #expect(box.actions.activeOverlayKeys?.press(closing) == true)
                await window.settle()
                await type("ta", in: text, window)
                #expect(box.rows.isEmpty && box.text == "/ta")
                text.selectAll(nil)
                text.insertText("", replacementRange: text.selectedRange())
                await type("/", in: text, window)
                #expect(box.rows.count == 3)
            }

            /// With the whole name typed ↩ is the box's, to send; ⇥ still completes it.
            @Test func returnSendsAWholeName() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await type("/task", in: text, window)
                #expect(box.rows == ["> /task"])
                #expect(await !press(.return, box, window))
                #expect(await press(.tab, box, window))
                #expect(box.text == "/task ")
            }

            @Test func itClosesWithTheCaretAwayOrTheBoxInactive() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                await type("/ta", in: text, window)
                #expect(box.actions.promptSuggestions != nil)
                box.active = false
                await window.settle()
                #expect(box.actions.promptSuggestions == nil)
                box.active = true
                box.text = "theirs"
                await window.settle()
                #expect(box.rows.isEmpty && box.actions.activeOverlayKeys == nil)
                await type("/nothing", in: text, window)
                #expect(box.actions.activeOverlayKeys == nil)
            }

            /// iOS registers a key once: the list's Esc, not the one that cancels a queued message's edit or clears the marks
            /// of a search, which would lose what's typed or leave the list open.
            @Test(arguments: [true, false]) func itsKeysComeBeforeTheKeymaps(editing: Bool) async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                let actions = box.actions
                actions.store.sessions = [try stoppedSession()]
                actions.select(7)
                actions.focused = .prompt
                if editing { actions.promptBox.editing = true } else { actions.perform(.findInSession) }
                let escape = KeyChord(.escape)
                #expect(actions.keymapShortcuts.contains(escape))
                await type("/", in: text, window)
                actions.focused = .prompt
                #expect(box.rows.count == 3)
                #expect(
                    !actions.keymapShortcuts.contains(escape) && !actions.keymapShortcuts.contains(KeyChord(.return)))
                #expect(await press(.escape, box, window))
                actions.focused = .prompt
                #expect(box.rows.isEmpty && box.text == "/")
                #expect(actions.keymapShortcuts.contains(escape), "the keymap's again")
            }

            @Test func aListThatDoesntLoadSaysWhy() async throws {
                let box = Box()
                box.failure = "no node"
                let (window, text) = try await showing(box)
                await type("/", in: text, window)
                #expect(box.suggestions.content == .failed("Commands didn't load: no node"))
                #expect(await !press(.down, box, window))
                #expect(await press(.escape, box, window))
                box.failure = nil
                text.selectAll(nil)
                await type("/", in: text, window)
                #expect(box.rows.count == 3, "another / asks again")
            }
        }
    }
#endif
