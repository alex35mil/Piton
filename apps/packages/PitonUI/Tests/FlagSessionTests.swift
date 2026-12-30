import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

private let hold = SessionFlagKind(key: "on_hold", name: "On Hold", color: .gray)
private let decide = SessionFlagKind(key: "decide", name: "Needs Decision", short: "Decide", color: .purple)

/// What the flag panel did.
@MainActor
private final class Taken {
    var saved: [String] = []
    var cleared = 0
    var closed = 0
    var refusal: String?

    struct Refused: Error, CustomStringConvertible {
        let description: String
    }

    func panel(_ current: SessionFlag? = nil, kind: String? = nil) -> FlagPanelModel {
        FlagPanelModel(
            name: "Fix login", current: current, kinds: [hold, decide], kind: kind,
            save: { kind, note in
                if let refusal = self.refusal { throw Refused(description: refusal) }
                self.saved.append("\(kind): \(note)")
            }, clear: { self.cleared += 1 }, close: { self.closed += 1 })
    }

    func settle() async throws {
        for _ in 0..<20 { await Task.yield() }
        try await Task.sleep(for: .milliseconds(20))
    }
}

/// The flag panel's rows and keys.
@MainActor
struct FlagPanelTests {
    /// It opens on the flag that was asked for, else the one the session has, else the first; clearing is offered only
    /// when there's something to clear.
    @Test func itOpensOnTheSessionsFlag() {
        let taken = Taken()
        let current = SessionFlag(key: "decide", kind: decide, note: "why")
        #expect(taken.panel().selected == 0 && taken.panel().rows == [.flag(hold), .flag(decide)])
        #expect(taken.panel(current).selected == 1 && taken.panel(current).note == "why")
        #expect(taken.panel(current).rows.last == .clear)
        #expect(taken.panel(current, kind: "on_hold").selected == 0)
        #expect(taken.panel(current, kind: "gone").selected == 1)
        #expect(taken.panel(SessionFlag(key: "gone", kind: nil)).selected == 0)
    }

    @Test func theKeysTakeAFlagWithTheNote() async throws {
        let taken = Taken()
        let panel = taken.panel()
        panel.note = "later"
        #expect(panel.press(KeyChord(.down)) && panel.selected == 1)
        #expect(panel.press(KeyChord(.down)) && panel.selected == 1, "the last row")
        #expect(panel.press(KeyChord(.return)))
        try await taken.settle()
        #expect(taken.saved == ["decide: later"] && taken.closed == 1)
        #expect(taken.panel().press(KeyChord(.digit1, [.command])))
        try await taken.settle()
        #expect(taken.saved == ["decide: later", "on_hold: "])
        #expect(!taken.panel().press(KeyChord(.digit3, [.command])), "no third flag")
        #expect(!taken.panel().press(KeyChord(.delete, [.command])), "nothing to clear: the text's")
        #expect(taken.panel(SessionFlag(key: "on_hold", kind: hold)).press(KeyChord(.delete, [.command])))
        #expect(taken.cleared == 1)
    }

    /// A refused note is still there to fix.
    @Test func aRefusedNoteStays() async throws {
        let taken = Taken()
        taken.refusal = "too long"
        let panel = taken.panel()
        panel.note = "a long one"
        panel.takeSelected()
        try await taken.settle()
        #expect(panel.failure == "too long" && panel.note == "a long one" && !panel.saving && taken.closed == 0)
    }
}

/// The note edited over the prompt box.
@MainActor
struct FlagNoteEditTests {
    private func edit(_ taken: Taken) -> FlagNoteEdit {
        FlagNoteEdit(
            session: 7, flag: SessionFlag(key: "on_hold", kind: hold, note: "one"),
            save: { note in
                taken.saved.append(note)
                if let refusal = taken.refusal { throw Taken.Refused(description: refusal) }
            }, close: { taken.closed += 1 })
    }

    /// Its field goes away however it ends, which saves nothing more.
    @Test func anEndedEditSendsNothing() async throws {
        let taken = Taken()
        let dropped = edit(taken)
        dropped.note = "two"
        #expect(dropped.press(KeyChord(.escape)))
        dropped.fieldGone(flagged: true)
        let cleared = edit(taken)
        cleared.note = "two"
        cleared.fieldGone(flagged: false)
        try await taken.settle()
        #expect(taken.saved.isEmpty && taken.closed == 2)
        let saved = edit(taken)
        saved.note = "two"
        #expect(saved.press(KeyChord(.return)))
        #expect(!saved.focused, "what's typed next is the prompt's")
        saved.fieldGone(flagged: true)
        try await taken.settle()
        saved.fieldGone(flagged: true)
        try await taken.settle()
        #expect(taken.saved == ["two"] && saved.phase == .ended)
    }

    /// Leaving for another session saves; a refused note waits, and takes no keys from the session in front.
    @Test func aRefusedNoteWaitsWithoutTheKeys() async throws {
        let taken = Taken()
        taken.refusal = "too long"
        let actions = handler()
        actions.store.sessions = [try stoppedSession(), try stoppedSession(["key": .integer(8)])]
        actions.select(7)
        let edit = edit(taken)
        actions.editingNote = edit
        #expect(actions.activeOverlayKeys === edit)
        edit.note = "two"
        actions.select(8)
        #expect(actions.activeOverlayKeys !== edit, "another session's keys")
        edit.fieldGone(flagged: true)
        try await taken.settle()
        #expect(edit.phase == .editing(failure: "too long") && edit.note == "two")
        edit.fieldGone(flagged: true)
        try await taken.settle()
        #expect(taken.saved == ["two"], "not sent again by itself")
        actions.select(7)
        #expect(actions.activeOverlayKeys !== edit, "until its field has the focus")
        actions.clearFlag(7)
        #expect(edit.phase == .ended)
    }
}

extension FlagNoteEditTests {
    /// In the floating panel, Esc drops the note's change before it closes the panel.
    @Test func escDropsTheNoteBeforeItClosesThePanel() async throws {
        let taken = Taken()
        let actions = handler()
        actions.store.sessions = [try stoppedSession()]
        actions.float(.session(7))
        let panel = UUID()
        actions.modals.push(panel) {}
        actions.floatingModal = panel
        #expect(!actions.escapeBeforeModal(), "the panel's")
        let edit = edit(taken)
        actions.editingNote = edit
        edit.note = "two"
        #expect(actions.escapeBeforeModal() && edit.phase == .ended)
        edit.fieldGone(flagged: true)
        try await taken.settle()
        #expect(taken.saved.isEmpty)
    }
}

#if os(macOS)
    import AppKit
    import SwiftUI

    extension FieldTypingTests {
        @MainActor
        @Suite(.serialized)
        struct FlagTyping {
            private func press(
                _ text: String, code: UInt16, _ modifiers: NSEvent.ModifierFlags = [], in window: NSWindow
            )
                async throws
            {
                NSApplication.shared.sendEvent(
                    try #require(
                        NSEvent.keyEvent(
                            with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
                            windowNumber: window.windowNumber, context: nil, characters: text,
                            charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)))
                await (window as? KeyWindow)?.settle()
            }

            /// Real presses in the panel: ⇧↩ adds a line, ↑ goes through the lines before the rows over them, ↩ flags.
            @Test func aNoteOfTwoLinesIsTypedInThePanel() async throws {
                let actions = handler()
                let taken = Taken()
                let panel = taken.panel(SessionFlag(key: "on_hold", kind: hold, note: "one"))
                actions.flagging = panel
                let window = await KeyWindow.showing(
                    FlagPanel(model: panel).keyDispatch(actions).environment(actions),
                    size: CGSize(width: 700, height: 500))
                #expect(window.firstResponder is NSTextView, "the note has the focus")
                // The windows other tests left say they're key too.
                for other in NSApp.windows where other !== window { other.makeFirstResponder(nil) }
                try await press("\r", code: 36, .shift, in: window)
                #expect(panel.note == "one\n" && taken.saved.isEmpty)
                try await press("\u{F701}", code: 125, .function, in: window)
                #expect(panel.selected == 1)
                try await press("\u{F700}", code: 126, .function, in: window)
                #expect(panel.selected == 1, "the caret goes up a line first")
                // The text's own moves need a window that's really key.
                (window.firstResponder as? NSTextView)?.moveToBeginningOfDocument(nil)
                try await press("\u{F700}", code: 126, .function, in: window)
                #expect(panel.selected == 0)
                try await press("\u{F701}", code: 125, .function, in: window)
                try await press("\r", code: 36, in: window)
                #expect(taken.saved == ["decide: one\n"])
            }

            /// The note over the prompt box is edited in place: ⇧↩ adds a line, Esc drops the change, and one the host
            /// didn't take stays in the field.
            @Test func theNoteIsEditedInPlace() async throws {
                let actions = handler()
                actions.store.sessions = [
                    try stoppedSession([
                        "flag": .object([
                            "key": .string("on_hold"), "note": .string("one"),
                            "kind": .object([
                                "name": .string("On Hold"), "color": .string("gray"), "priority": .string("low"),
                            ]),
                        ])
                    ])
                ]
                actions.select(7)
                let window = await KeyWindow.showing(
                    FlagStrip(store: actions.store, session: 7).keyDispatch(actions).environment(actions),
                    size: CGSize(width: 600, height: 200))
                #expect(try await window.press("one"))
                let editor = { try #require(window.firstResponder as? NSTextView) }
                #expect(try editor().string == "one")
                try await press("\r", code: 36, .shift, in: window)
                #expect(try editor().string == "one\n")
                try await press("\u{1B}", code: 53, in: window)
                #expect(try await window.press("one"), "back to what it was")
                try editor().insertText("two", replacementRange: NSRange(location: 3, length: 0))
                await window.settle()
                try await press("\r", code: 36, in: window)
                // There's no host here to take it.
                guard case .editing(.some) = actions.editingNote?.phase else {
                    Issue.record("refused")
                    return
                }
                #expect(actions.editingNote?.note == "onetwo")
                // What was typed goes on in the panel.
                actions.flag(try #require(actions.store.sessions.first))
                #expect(actions.flagging?.note == "onetwo" && actions.editingNote == nil)
            }

            /// The strip is as tall while its note is edited, and right after.
            @Test(arguments: ["one", "one\ntwo\nthree"]) func nothingMovesAsTheNoteBecomesAField(note: String)
                async throws
            {
                let actions = handler()
                actions.store.sessions = [
                    try stoppedSession([
                        "flag": .object([
                            "key": .string("on_hold"), "note": .string(note),
                            "kind": .object([
                                "name": .string("On Hold"), "color": .string("gray"), "priority": .string("low"),
                            ]),
                        ])
                    ])
                ]
                actions.select(7)
                final class Heights { var seen: [CGFloat] = [] }
                let heights = Heights()
                let window = await KeyWindow.showing(
                    FlagStrip(store: actions.store, session: 7)
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.height
                        } action: {
                            heights.seen.append($0)
                        }
                        .keyDispatch(actions).environment(actions), size: CGSize(width: 600, height: 300))
                let shown = try #require(heights.seen.last)
                heights.seen = []
                actions.editNote(of: try #require(actions.store.sessions.first))
                await window.settle()
                #expect((window.firstResponder as? NSTextView)?.string == note)
                try await press("\u{1B}", code: 53, in: window)
                #expect(actions.editingNote == nil)
                #expect(heights.seen.allSatisfy { abs($0 - shown) < 0.6 }, "\(shown): \(heights.seen)")
            }

            /// A stopped session has no prompt box: its note has the focus while it's written, and nothing is typed in once it's left.
            @Test func aStoppedSessionsNoteIsLeftByDirection() async throws {
                let actions = handler()
                actions.store.sessions = [
                    try stoppedSession(["flag": .object(["key": .string("on_hold"), "note": .string("later")])])
                ]
                actions.select(7)
                let window = await KeyWindow.showing(
                    SessionView(store: actions.store, session: 7, chrome: .none)
                        .keyDispatch(actions).environment(actions), size: CGSize(width: 600, height: 500))
                let sidebar = UUID()
                actions.register(areaView: sidebar, .sidebar, in: nil)
                actions.measured(areaView: sidebar, CGRect(x: -300, y: 0, width: 300, height: 500))
                let conversation = UUID()
                actions.register(areaView: conversation, .prompt, in: nil)
                actions.measured(areaView: conversation, CGRect(x: 0, y: 0, width: 600, height: 500))
                actions.editNote(of: try #require(actions.store.sessions.first))
                await window.settle()
                #expect((window.firstResponder as? NSTextView)?.string == "later")
                #expect(actions.focusedArea(in: nil) == .prompt)
                _ = actions.press(KeyChord(.left, [.control, .shift]))
                await window.settle()
                #expect(actions.showsFocus(.sidebar, in: nil) && actions.editingNote?.focused != true)
                #expect((window.firstResponder as? NSTextView)?.isEditable != true, "nothing is typed in")
            }

            /// Back on a session whose note was refused, the strip starts with the field: laid out as any other.
            @Test func aStripThatOpensOnItsFieldIsLaidOutTheSame() async throws {
                func height(editing: Bool) async throws -> CGFloat {
                    let actions = handler()
                    actions.store.sessions = [
                        try stoppedSession([
                            "flag": .object(["key": .string("on_hold"), "note": .string("one\ntwo")])
                        ])
                    ]
                    actions.select(7)
                    if editing { actions.editNote(of: try #require(actions.store.sessions.first)) }
                    final class Seen { var height: CGFloat = 0 }
                    let seen = Seen()
                    let window = await KeyWindow.showing(
                        FlagStrip(store: actions.store, session: 7)
                            .onGeometryChange(for: CGFloat.self) {
                                $0.size.height
                            } action: {
                                seen.height = $0
                            }
                            .environment(actions), size: CGSize(width: 600, height: 300))
                    let height = seen.height
                    window.makeFirstResponder(nil)
                    return height
                }
                let (shown, edited) = (try await height(editing: false), try await height(editing: true))
                #expect(shown > 0 && abs(shown - edited) < 0.6, "\(shown), \(edited)")
            }

            /// A question over the prompt box, one that comes while the note is typed too, never takes a key from the note:
            /// a digit would answer it. The keys are its again once the note is done.
            @Test func aNoteTypedUnderAQuestionDoesntAnswerIt() async throws {
                let actions = handler()
                actions.store.sessions = [
                    try stoppedSession(["flag": .object(["key": .string("on_hold"), "note": .string("one")])])
                ]
                actions.select(7)
                let question = try QuestionCardTests.command()
                let card = QuestionCardModel(
                    question, at: QuestionPlace(session: 7, modal: nil), store: actions.store, actions: actions,
                    boxIsEmpty: { true }, layout: { .keys })
                let draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                let window = await KeyWindow.showing(
                    VStack {
                        QuestionCard(model: card, question: question, room: 300, diffs: { throw CancellationError() })
                        FlagStrip(store: actions.store, session: 7)
                        PromptBox(
                            store: actions.store, place: .session(7), draft: draft,
                            images: DraftImages(store: actions.store, draft: draft), placeholder: "Message",
                            send: .live(working: false, send: { _, _ in }, stop: {}, editing: nil, editLast: nil),
                            settings: .testing)
                    }
                    .keyDispatch(actions).environment(actions), size: CGSize(width: 600, height: 600))
                #expect(card.hasKeys)
                #expect(try await window.press("one"))
                try await Task.sleep(for: QuestionCardModel.settling)
                #expect(!card.hasKeys && (window.firstResponder as? NSTextView)?.string == "one")
                // As a question that comes now does.
                card.appear()
                #expect(!card.hasKeys)
                try await Task.sleep(for: QuestionCardModel.settling)
                for key in [Key.digit1, .space, .r, .d, .down] {
                    #expect(actions.press(KeyChord(key)) == .passThrough, "\(key)")
                }
                #expect(!card.isSending)
                try await press("\u{1B}", code: 53, in: window)
                #expect(actions.editingNote == nil && card.hasKeys && !card.isSending)
            }
        }
    }
#endif
