#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    extension FieldTypingTests.KeyWindow {
        /// The prompt box's text.
        var promptText: PromptTextView? {
            func find(_ view: NSView) -> PromptTextView? {
                (view as? PromptTextView) ?? view.subviews.lazy.compactMap(find).first
            }
            return contentView.flatMap(find)
        }
    }

    extension FieldTypingTests {
        /// The prompt box's text view, in a real box.
        @MainActor @Suite struct PromptTexts {
            @MainActor @Observable final class Box {
                var state = PromptState.enabled
                var sent: [MessageText] = []
                let actions = handler()
                let draft: PromptDraft
                let images: DraftImages

                init(_ text: MessageText = "") {
                    draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                    draft.edit(text)
                    images = DraftImages(store: actions.store, draft: draft)
                }
            }

            struct Screen: View {
                let box: Box

                var body: some View {
                    VStack {
                        TextField("Other", text: .constant(""))
                        Spacer(minLength: 0)
                        PromptBox(
                            store: box.actions.store, place: .session(7), draft: box.draft, images: box.images,
                            placeholder: "Message",
                            state: box.state,
                            send: .live(
                                working: false, send: { _, text in box.sent.append(text) }, stop: {}, editing: nil,
                                editLast: nil),
                            settings: .testing)
                    }
                    .keyDispatch(box.actions).environment(box.actions)
                }
            }

            private func showing(_ box: Box) async throws -> (KeyWindow, PromptTextView) {
                let window = await KeyWindow.showing(Screen(box: box), size: CGSize(width: 500, height: 500))
                let text = try #require(window.promptText)
                #expect(window.firstResponder === text, "an enabled box takes the focus as it appears")
                return (window, text)
            }

            private func board(_ fill: (NSPasteboard) -> Void) -> NSPasteboard {
                let board = NSPasteboard.withUniqueName()
                board.clearContents()
                fill(board)
                return board
            }

            private func paste(_ string: String, into text: PromptTextView) {
                let board = board { $0.setString(string, forType: .string) }
                #expect(text.readSelection(from: board, type: .string))
                // As `paste(_:)` does, which reads only the user's own pasteboard.
                text.didChangeText()
            }

            /// Whether the caret's line is inside what the box shows.
            private func showsCaret(_ text: PromptTextView) throws -> Bool {
                let window = try #require(text.window)
                let clip = try #require(text.enclosingScrollView?.contentView)
                let screen = text.firstRect(forCharacterRange: text.selectedRange(), actualRange: nil)
                let caret = text.convert(window.convertFromScreen(screen), from: nil)
                return caret.height > 0 && caret.minY >= clip.bounds.minY - 1 && caret.maxY <= clip.bounds.maxY + 1
            }

            private static let long = (1...60).map { "line \($0)" }.joined(separator: "\n")

            /// #661: the box is one line tall as the text comes, and grows after.
            @Test(arguments: ["", "before after"]) func aLongTextIntoAShortBoxShowsTheCaret(text start: String)
                async throws
            {
                let box = Box(MessageText(start))
                let (window, text) = try await showing(box)
                text.setSelectedRange(NSRange(location: start.isEmpty ? 0 : 7, length: 0))
                text.insert(MessageText(Self.long))
                await window.settle()
                #expect(text.selectedRange().location == (start.isEmpty ? 0 : 7) + Self.long.count)
                #expect(try showsCaret(text))
                #expect(text.enclosingScrollView!.contentView.bounds.minY > 0)
                text.insert(MessageText(String(repeating: "words that wrap ", count: 200)))
                await window.settle()
                #expect(try showsCaret(text))
                #expect(box.draft.text == MessageText(text.string))
            }

            /// As tall as its lines, from the theme's least to its most.
            @Test func itGrowsToTheLineLimit() async throws {
                let box = Box()
                let (window, text) = try await showing(box)
                let scroll = try #require(text.enclosingScrollView)
                let theme = Theme(Theme.builtIn, appearance: .dark)
                let least = scroll.frame.height
                let line = least / CGFloat(theme.number("prompt.lines.min"))
                #expect(line > 10 && least > line)
                text.insertText("one", replacementRange: text.selectedRange())
                await window.settle()
                #expect(scroll.frame.height == least, "its first line leaves the box as it was")
                text.selectAll(nil)
                text.insertText("one\ntwo\n", replacementRange: text.selectedRange())
                await window.settle()
                #expect(scroll.frame.height == line * 3, "its empty last line too")
                text.insert(MessageText(Self.long))
                await window.settle()
                let most = line * CGFloat(theme.number("prompt.lines.max"))
                #expect(scroll.frame.height == most)
                box.draft.edit("short")
                await window.settle()
                #expect(scroll.frame.height == least)
            }

            /// The focus going elsewhere and back moves neither the scroll nor the caret.
            @Test func theScrollAndTheCaretStayWhileTheFocusIsAway() async throws {
                let box = Box(MessageText(Self.long))
                let (window, text) = try await showing(box)
                let clip = try #require(text.enclosingScrollView?.contentView)
                text.setSelectedRange(NSRange(location: 20, length: 4))
                clip.scroll(to: CGPoint(x: 0, y: 200))
                window.makeFirstResponder(window.fields.first)
                await window.settle()
                #expect(window.firstResponder !== text)
                #expect(clip.bounds.minY == 200)
                #expect(text.takeFocus())
                await window.settle()
                #expect(window.firstResponder === text)
                #expect(clip.bounds.minY == 200)
                #expect(text.selectedRange() == NSRange(location: 20, length: 4))
            }

            /// Another device's text, a queued message opened: it replaces everything, and undo doesn't bring the old one back.
            @Test func aTextFromOutsideReplacesIt() async throws {
                let box = Box("mine")
                let (window, text) = try await showing(box)
                text.insertText("!", replacementRange: text.selectedRange())
                #expect(box.draft.text == "mine!")
                #expect(text.undoManager?.canUndo == true)
                box.draft.edit("theirs")
                await window.settle()
                #expect(text.string == "theirs" && text.selectedRange() == NSRange(location: 6, length: 0))
                #expect(text.undoManager?.canUndo == false)
            }

            @Test func returnSendsAndADisabledBoxTakesNothing() async throws {
                let box = Box("hello")
                let (window, text) = try await showing(box)
                text.insertNewlineIgnoringFieldEditor(nil)
                #expect(text.string == "hello\n" && box.sent.isEmpty)
                text.doCommand(by: #selector(NSResponder.insertNewline(_:)))
                #expect(box.sent == ["hello"])
                box.state = .disabled
                await window.settle()
                #expect(window.firstResponder !== text && !text.takeFocus())
                #expect(!text.readSelection(from: board { $0.setString("x", forType: .string) }, type: .string))
                #expect(text.string == "hello\n", "it keeps its text")
                box.state = .enabled
                await window.settle()
                #expect(window.firstResponder === text)
            }

            /// Text an input method is composing stays its own while the draft follows it.
            @Test func composedTextStaysMarked() async throws {
                let box = Box("a ")
                let (window, text) = try await showing(box)
                text.setMarkedText(
                    "にほ", selectedRange: NSRange(location: 2, length: 0),
                    replacementRange: NSRange(location: NSNotFound, length: 0))
                await window.settle()
                #expect(text.hasMarkedText() && text.markedRange() == NSRange(location: 2, length: 2))
                text.insertText("日本", replacementRange: NSRange(location: NSNotFound, length: 0))
                await window.settle()
                #expect(!text.hasMarkedText())
                #expect(text.string == "a 日本" && box.draft.text == "a 日本")
            }

            @Test func voiceOverReadsItAsAField() async throws {
                let box = Box("hello")
                let (window, text) = try await showing(box)
                #expect(text.accessibilityLabel() == "Message")
                #expect(text.accessibilityValue() as? String == "hello")
                #expect(text.accessibilityRole() == .textArea && text.isAccessibilityEnabled())
                box.state = .disabled
                await window.settle()
                #expect(!text.isAccessibilityEnabled())
            }

            // MARK: Pasting and dropping

            private var png: Data {
                NSImage(size: CGSize(width: 2, height: 2), flipped: false) { rect in
                    NSColor.red.setFill()
                    rect.fill()
                    return true
                }.png ?? Data()
            }

            /// Images go to the box, unless there's text with them; styled text comes plain.
            @Test func imagesAttachAndTextPastes() async throws {
                let (_, text) = try await showing(Box())
                var attached = 0
                text.actions = PromptTextActions(
                    submit: {}, attach: { attached += $0.count }, press: { _ in false },
                    caret: { _ in }, references: handler().references(of: nil))
                let png = png
                #expect(text.readSelection(from: board { $0.setData(png, forType: .png) }, type: .png))
                #expect(attached == 1 && text.string.isEmpty)
                let both = board {
                    $0.setData(png, forType: .png)
                    $0.setString("words", forType: .string)
                }
                #expect(text.readSelection(from: both, type: .string))
                #expect(attached == 1 && text.string == "words")

                let file = FileManager.default.temporaryDirectory.appending(path: "\(UUID()).png")
                try png.write(to: file)
                defer { try? FileManager.default.removeItem(at: file) }
                let copied = board {
                    $0.writeObjects([file as NSURL])
                    $0.setString("name.png", forType: .string)
                }
                let chosen = text.preferredPasteboardType(from: [.string, .fileURL], restrictedToTypesFrom: nil)
                #expect(chosen == .fileURL)
                #expect(text.readSelection(from: copied, type: .fileURL))
                #expect(attached == 2 && text.string == "words")

                let styled = NSAttributedString(
                    string: " bold", attributes: [.font: NSFont.boldSystemFont(ofSize: 40)])
                let rich = board { $0.writeObjects([styled]) }
                #expect(text.readSelection(from: rich, type: .string))
                #expect(text.string == "words bold")
                let font = text.textStorage?.attribute(.font, at: 7, effectiveRange: nil) as? NSFont
                #expect(font?.pointSize == text.font?.pointSize)
            }

            // MARK: Chips

            private static let chip = Reference.file(path: "App/Sources/main.swift")

            private func chips(in text: PromptTextView) throws -> [Reference] {
                let storage = try #require(text.textStorage)
                return MessageText(of: storage).parts.compactMap {
                    switch $0 {
                    case .reference(let reference): reference
                    case .text: nil
                    }
                }
            }

            @Test func aChipIsOneCharacter() async throws {
                let box = Box("see ")
                let (window, text) = try await showing(box)
                let line = text.enclosingScrollView?.frame.height
                text.insert(MessageText([.reference(Self.chip)]))
                text.insert(" now")
                await window.settle()
                #expect(box.draft.text == MessageText([.text("see "), .reference(Self.chip), .text(" now")]))
                #expect(text.textStorage?.length == 9, "one character among the text")
                #expect(try chips(in: text) == [Self.chip], "the draft's text coming back leaves it")
                #expect(text.enclosingScrollView?.frame.height == line, "a line with a chip is as tall as one without")

                // Moved over and selected.
                text.setSelectedRange(NSRange(location: 4, length: 0))
                text.moveRight(nil)
                #expect(text.selectedRange() == NSRange(location: 5, length: 0))
                text.insertText("!", replacementRange: text.selectedRange())
                #expect(try chips(in: text).count == 1, "what's typed after it is text")
                #expect(box.draft.text.plain == "see App/Sources/main.swift! now")
                text.setSelectedRange(NSRange(location: 5, length: 0))
                text.moveLeftAndModifySelection(nil)
                #expect(text.selectedRange() == NSRange(location: 4, length: 1))

                // Copied: its text for others, itself for a prompt box.
                let copy = board { _ in }
                #expect(text.writeSelection(to: copy, types: text.writablePasteboardTypes))
                #expect(copy.string(forType: .string) == "App/Sources/main.swift")
                text.setSelectedRange(NSRange(location: 0, length: 0))
                #expect(text.readSelection(from: copy, type: text.readablePasteboardTypes[0]))
                #expect(try chips(in: text) == [Self.chip, Self.chip])

                // Deleted, and brought back.
                text.undoManager?.endUndoGrouping()
                text.undoManager?.beginUndoGrouping()
                text.deleteBackward(nil)
                #expect(try chips(in: text).count == 1 && box.draft.text.plain == "see App/Sources/main.swift! now")
                text.undoManager?.undo()
                #expect(try chips(in: text).count == 2, "undo brings the chip back")
                #expect(box.draft.text.plain == "App/Sources/main.swiftsee App/Sources/main.swift! now")
            }

            /// Equal chips side by side stay two, and another theme draws them again.
            @Test func aStyleKeepsTheChips() async throws {
                let style = PromptTextStyle(theme: Theme(Theme.builtIn, appearance: .dark), state: .enabled)
                let message = MessageText([.text("a"), .reference(Self.chip), .reference(Self.chip), .text("b")])
                let text = NSMutableAttributedString(attributedString: message.attributed(style))
                #expect(MessageText(of: text) == message)
                PromptTextStyle(theme: Theme(Theme.builtIn, appearance: .light), state: .disabled).apply(to: text)
                #expect(MessageText(of: text) == message)
                #expect(MessageText(copied: message.encoded) == message)
            }

            // MARK: Long pastes

            @Test func aLongPasteIsAChipAndTurnsIntoText() async throws {
                let box = Box("see ")
                let (window, text) = try await showing(box)
                text.undoManager?.groupsByEvent = false
                func step(_ change: () -> Void) {
                    text.undoManager?.beginUndoGrouping()
                    change()
                    text.undoManager?.endUndoGrouping()
                }
                step { paste("short\ntext", into: text) }
                #expect(box.draft.text == "see short\ntext")
                step { paste(Self.long, into: text) }
                await window.settle()
                let chip = Reference.paste(Paste(text: Self.long))
                #expect(box.draft.text == MessageText([.text("see short\ntext"), .reference(chip)]))
                #expect(chip.label == "Pasted 60 lines")

                // Copied to another app it's the text, and to a prompt box a chip.
                text.setSelectedRange(NSRange(location: text.selectedRange().location - 1, length: 1))
                let copy = board { _ in }
                #expect(text.writeSelection(to: copy, types: text.writablePasteboardTypes))
                #expect(copy.string(forType: .string) == Self.long)
                let copied = MessageText(copied: copy.data(forType: .init(MessageText.pasteboardType)))
                #expect(copied == MessageText([.reference(chip)]))

                let editor = try #require((text.enclosingScrollView?.superview as? PromptTextHost)?.editor)
                step { editor.unfold(Paste(text: Self.long)) }
                #expect(box.draft.text == MessageText("see short\ntext" + Self.long))
                text.undoManager?.undo()
                #expect(box.draft.text.parts.last == .reference(chip), "one step brings the chip back")
                text.undoManager?.undo()
                #expect(box.draft.text == "see short\ntext", "and one takes the paste out")
                editor.unfold(Paste(text: Self.long))
                #expect(box.draft.text == "see short\ntext", "its chip is gone")
            }

            /// ⇧⌘E, then ↩ or Esc, with no pointer.
            @Test func theKeysOpenThePasteClosestToTheCaret() async throws {
                func paste(_ word: String) -> Reference {
                    .paste(Paste(text: (1...11).map { "\(word) \($0)" }.joined(separator: "\n")))
                }
                let (first, second) = (paste("a"), paste("b"))
                let original = MessageText([.reference(first), .text(" and then "), .reference(second)])
                let box = Box(original)
                let (window, text) = try await showing(box)
                #expect(box.actions.press(KeyChord(.e, [.shift, .command])) == .run(.openPaste))
                await window.settle()
                let dialog = try #require(box.actions.dialog)
                dialog.cancel()
                #expect(box.actions.dialog == nil)
                #expect(MessageText(of: text.styledText) == original)

                let editor = try #require((text.enclosingScrollView?.superview as? PromptTextHost)?.editor)
                #expect(editor.closestPaste.map(Reference.paste) == second)
                text.setSelectedRange(NSRange(location: 2, length: 0))
                #expect(editor.closestPaste.map(Reference.paste) == first)
                text.setSelectedRange(NSRange(location: 0, length: 2))
                text.insertText("", replacementRange: text.selectedRange())
                #expect(editor.closestPaste.map(Reference.paste) == second)
                box.draft.edit("none")
                await window.settle()
                #expect(editor.closestPaste == nil)
                box.actions.perform(.openPaste)
                await window.settle()
                #expect(box.actions.dialog == nil)
            }

            /// Another device's draft shows its chips here.
            @Test func aDraftFromElsewhereShowsItsChips() async throws {
                let box = Box("mine")
                let (window, text) = try await showing(box)
                box.draft.edit(MessageText([.text("in "), .reference(Self.chip)]))
                await window.settle()
                #expect(try chips(in: text) == [Self.chip] && text.textStorage?.length == 4)
            }
        }
    }
#endif
