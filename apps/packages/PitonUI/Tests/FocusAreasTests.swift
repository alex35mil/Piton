import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

/// The focus among a window's areas: where the keys take it, and what each has.
@MainActor
struct FocusAreasTests {
    private static let places: [FocusArea: CGRect] = [
        .sidebar: CGRect(x: 0, y: 0, width: 300, height: 800),
        .conversation: CGRect(x: 300, y: 0, width: 400, height: 700),
        .prompt: CGRect(x: 300, y: 700, width: 400, height: 100),
        .mockup: CGRect(x: 700, y: 0, width: 600, height: 500),
        .comments: CGRect(x: 700, y: 500, width: 600, height: 300),
    ]

    private func key(_ direction: Key) -> KeyChord { KeyChord(direction, [.control, .shift]) }

    @discardableResult
    private func show(_ areas: [FocusArea], in modal: UUID? = nil, on actions: ActionHandler) -> [FocusArea: UUID] {
        var ids: [FocusArea: UUID] = [:]
        for area in areas {
            let id = UUID()
            ids[area] = id
            actions.register(areaView: id, area, in: modal)
            actions.measured(areaView: id, Self.places[area]!)
        }
        return ids
    }

    /// A window on session 7, with 8 above it.
    private func window() throws -> ActionHandler {
        let actions = handler()
        actions.store.sessions = [try liveSession(.idle), try liveSession(.idle, ["key": .integer(8)])]
        actions.select(7)
        actions.focused = .prompt
        return actions
    }

    private func withPanel() throws -> ActionHandler {
        let actions = try window()
        actions.openReviewPanel(.newest, of: 7)
        actions.reviewPanelBeside = PreviewPanelSplit(400, in: 1200, column: 400...860)
        show(FocusArea.allCases, on: actions)
        return actions
    }

    @Test func theKeysMoveItAndItStaysWhereThereIsNothing() throws {
        let actions = try withPanel()
        #expect(actions.focusedArea(in: nil) == .prompt && actions.promptHasKeys)
        let walk: [(Key, FocusArea)] = [
            (.down, .prompt), (.up, .conversation), (.left, .sidebar), (.left, .sidebar), (.right, .conversation),
            (.right, .mockup), (.down, .comments), (.left, .conversation), (.down, .prompt), (.right, .comments),
        ]
        for (step, (direction, area)) in walk.enumerated() {
            guard case .run(.focus) = actions.press(key(direction)) else {
                Issue.record("step \(step): the key wasn't taken")
                return
            }
            #expect(actions.focusedArea(in: nil) == area, "step \(step)")
            #expect(actions.promptHasKeys == (area == .prompt), "step \(step)")
            #expect(FocusArea.allCases.filter { actions.showsFocus($0, in: nil) } == [area], "one shows it")
        }
    }

    @Test func eachAreaHasItsKeys() throws {
        let actions = try withPanel()
        actions.focus(.sidebar)
        #expect(actions.path.last == .conversation && actions.path.contains(.sessionList))
        #expect(actions.typingBox == nil, "there's no box here to type in, and nothing else takes it")
        let keys = try #require(actions.activeOverlayKeys)
        #expect(keys.press(KeyChord(.up)))
        #expect(actions.selection == 8 && actions.focusedArea(in: nil) == .sidebar, "the next key goes on")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.down)) == true)
        #expect(actions.selection == 7)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.return)) == true)
        #expect(actions.promptHasKeys && actions.activeOverlayKeys == nil)

        actions.focus(.conversation)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.up)) == true)
        #expect(actions.scrollRequest?.move == .lines(-1))
        #expect(actions.activeOverlayKeys?.press(KeyChord(.a)) == false)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.promptHasKeys)

        actions.focus(.comments)
        #expect(actions.path == KeymapContext.focusedReviewPanel.path)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.promptHasKeys)

        // The page's keys are its own.
        actions.focus(.mockup)
        #expect(actions.activeOverlayKeys == nil && actions.mockupFocused)
    }

    @Test func aSessionChosenOtherwiseStartsInItsPromptBox() throws {
        let actions = try withPanel()
        for area in [FocusArea.sidebar, .conversation, .mockup] {
            actions.select(7)
            actions.focus(area)
            actions.select(8)
            #expect(actions.focusedArea(in: nil) == .prompt, "\(area)")
        }
    }

    @Test func anAreaThatGoesGivesItBack() throws {
        let actions = try window()
        let views = show([.sidebar, .conversation, .prompt], on: actions)
        actions.focus(.sidebar)
        actions.unregister(areaView: try #require(views[.sidebar]))
        #expect(actions.promptHasKeys)
        // Another view of the same area came first.
        actions.focus(.conversation)
        show([.conversation], on: actions)
        actions.unregister(areaView: try #require(views[.conversation]))
        #expect(actions.focusedArea(in: nil) == .conversation)
    }

    /// A stopped session has no prompt box: its conversation has the focus, and Esc has nowhere to go.
    @Test func withoutAPromptBoxTheConversationHasIt() throws {
        let actions = try window()
        show([.sidebar, .conversation], on: actions)
        #expect(actions.focusedArea(in: nil) == .conversation && !actions.promptHasKeys)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == false)
        _ = actions.press(key(.left))
        #expect(actions.focusedArea(in: nil) == .sidebar)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.focusedArea(in: nil) == .conversation)
    }

    @Test func overTheWindowOnlyThePanelsAreasAreThere() throws {
        let actions = try withPanel()
        actions.reviewPanelBeside = nil
        #expect(actions.reviewPanelCovers && actions.focusedArea(in: nil) == nil)
        _ = actions.press(key(.left))
        #expect(actions.mockupFocused, "into it, whichever way")
        _ = actions.press(key(.left))
        #expect(actions.mockupFocused, "the conversation is under it")
        _ = actions.press(key(.down))
        #expect(actions.focusedArea(in: nil) == .comments)
        #expect(!actions.canRun(.reviewPanel(.close)), "Esc leaves the comments first")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.canRun(.reviewPanel(.close)))
    }

    @Test func theFloatingPanelHasItsOwnAndADialogNone() throws {
        let actions = try withPanel()
        actions.focus(.sidebar)
        actions.store.chats = [ChatEntry(chat: 2, scope: .project(source: "/p/app"), name: "app")]
        actions.float(.chat(2))
        let modal = UUID()
        actions.modals.push(modal) {}
        actions.floatingModal = modal
        show([.conversation, .prompt], in: modal, on: actions)
        #expect(actions.promptHasKeys && !actions.showsFocus(.sidebar, in: nil))
        _ = actions.press(key(.up))
        #expect(actions.showsFocus(.conversation, in: modal))
        _ = actions.press(key(.left))
        #expect(actions.showsFocus(.conversation, in: modal), "the sidebar is under it")
        let dialog = UUID()
        actions.modals.push(dialog) {}
        #expect(!actions.canRun(.focus(.down)) && actions.press(key(.down)) == .passThrough)
        actions.modals.remove(dialog)
        actions.modals.remove(modal)
        actions.closeFloating()
        #expect(actions.focusedArea(in: nil) == .sidebar, "as the window was left")
    }

    /// A question is over the prompt box: it has the keys while the focus is there, and one that comes doesn't move it.
    @Test func aQuestionKeepsThePromptBoxsKeys() throws {
        let actions = try window()
        show([.sidebar, .conversation, .prompt], on: actions)
        actions.focus(.sidebar)
        let question = try QuestionCardTests.command()
        let place = QuestionPlace(session: 7, modal: nil)
        let card = QuestionCardModel(
            question, at: place, store: actions.store, actions: actions, boxIsEmpty: { true }, layout: { .keys })
        card.appear()
        #expect(actions.answering == nil && actions.focusedArea(in: nil) == .sidebar)
        actions.focus(.prompt)
        #expect(actions.answering === card && !actions.promptHasKeys)
        _ = actions.press(key(.up))
        #expect(actions.focusedArea(in: nil) == .conversation && actions.answering == nil)
        _ = actions.press(key(.down))
        #expect(actions.answering === card, "as it was left")
        // Out of an area by its own keys too.
        for (area, chord) in [
            (FocusArea.conversation, KeyChord(.escape)), (.sidebar, KeyChord(.escape)), (.sidebar, KeyChord(.return)),
        ] {
            actions.focus(area)
            #expect(actions.activeOverlayKeys?.press(chord) == true)
            #expect(actions.answering === card, "\(area)")
        }
        actions.returnToPrompt()
        #expect(actions.promptHasKeys)
        // A click on it from elsewhere brings the focus.
        actions.focus(.conversation)
        actions.answer(at: place)
        #expect(actions.answering === card)
    }

    @Test func selectedTextBringsItToTheConversation() throws {
        let actions = try window()
        show([.sidebar, .conversation, .prompt], on: actions)
        actions.focused = .conversation
        #expect(actions.focusedArea(in: nil) == .conversation)
        actions.returnToPrompt()
        actions.focused = .prompt
        #expect(actions.promptHasKeys)
        for area in [FocusArea.sidebar, .prompt] {
            actions.focused = .app
            actions.focus(area)
            actions.focused = .conversation
            #expect(actions.focusedArea(in: nil) == .conversation, "\(area)")
        }
    }

    @Test func selectedTextBringsItFromTheReviewPanel() throws {
        let actions = try withPanel()
        for area in [FocusArea.comments, .mockup] {
            actions.focused = .app
            actions.focus(area)
            actions.focused = .conversation
            #expect(actions.focusedArea(in: nil) == .conversation, "\(area)")
        }
    }

    /// A stopped session's find bar is typed in, though there's no prompt box: its keys are its own while it's open.
    @Test func findOnAStoppedSessionHasItsKeys() throws {
        let actions = try window()
        show([.sidebar, .conversation], on: actions)
        actions.focus(.sidebar)
        actions.perform(.findInSession)
        // The bar registers what's under the conversation, and takes the focus.
        let bar = show([.prompt], on: actions)
        actions.focused = .findBar
        #expect(actions.focusedArea(in: nil) == .prompt && actions.path.last == .findBar)
        #expect(actions.press(KeyChord(.return, [.shift])) == .run(.findNext))
        #expect(actions.activeOverlayKeys == nil, "the arrows are the field's")
        _ = actions.press(key(.up))
        #expect(actions.focusedArea(in: nil) == .conversation)
        _ = actions.press(key(.down))
        #expect(actions.focusedArea(in: nil) == .prompt)
        #expect(actions.closeFindBar())
        actions.unregister(areaView: try #require(bar[.prompt]))
        actions.focused = .app
        #expect(actions.focusedArea(in: nil) == .conversation)
    }

    /// A flag's note is over the prompt box: writing it brings the focus there, and leaving it ends it.
    @Test func aFlagsNoteIsThePromptBoxs() throws {
        let actions = try window()
        show([.sidebar, .conversation, .prompt], on: actions)
        actions.store.sessions = [
            try liveSession(
                .idle,
                [
                    "flag": .object([
                        "key": .string("on_hold"), "name": .string("On Hold"), "color": .string("yellow"),
                        "note": .string("later"), "at": .integer(1),
                    ])
                ])
        ]
        for area in [FocusArea.conversation, .sidebar] {
            actions.focus(area)
            actions.editNote(of: try #require(actions.store.sessions.first))
            let edit = try #require(actions.editingNote)
            #expect(actions.focusedArea(in: nil) == .prompt && edit.focused)
            _ = actions.press(key(.up))
            #expect(actions.focusedArea(in: nil) == .conversation && !edit.focused)
            edit.end()
        }
    }
}
