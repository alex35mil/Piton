import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit
@testable import PitonUI

/// The focus among a window's areas: where the keys take it, and what each has.
@MainActor
struct FocusAreasTests {
    private static let places: [FocusArea: CGRect] = [
        .sidebar: CGRect(x: 0, y: 0, width: 300, height: 800),
        .prompt: CGRect(x: 300, y: 0, width: 400, height: 800),
        .widgets: CGRect(x: 700, y: 0, width: 320, height: 800),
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

    /// A window on session 7, with 8 above it, whose widgets are Work, Context, and Environment.
    private func window(device: ClientDevice = .mac) throws -> ActionHandler {
        // Every widget, in order: another test may have left this process a list of its own.
        UserDefaults.standard.removeObject(forKey: SessionWidgetPreferences.cacheKey)
        let actions = handler(device: device)
        actions.store.sessions = [try liveSession(.idle), try liveSession(.idle, ["key": .integer(8)])]
        actions.store.contexts[7] = try JSON.object([
            "work": .object([:]),
            "context": .object([
                "window": .integer(100), "total_tokens": .integer(1), "cost": .number(1), "tool_calls": .integer(1),
            ]),
            "environment": .object([
                "runtime": .object(["kind": .string("host")]), "clients": .array([]),
                "fnox": .object(["state": .string("off")]), "mcp": .array([]),
            ]),
        ]).decode(SessionContext.self)
        actions.select(7)
        actions.focused = .prompt
        return actions
    }

    private func withPanel() throws -> ActionHandler {
        let actions = try window()
        actions.roomMeasured(.roomy)
        actions.openReviewPanel(.newest, of: 7)
        // The widgets are there for a moment, on their way out.
        show(FocusArea.allCases, on: actions)
        return actions
    }

    @Test func theKeysMoveItAndItStaysWhereThereIsNothing() throws {
        let actions = try withPanel()
        #expect(actions.focusedArea(in: nil) == .prompt && actions.promptHasKeys)
        let walk: [(Key, FocusArea)] = [
            (.down, .prompt), (.up, .prompt), (.left, .sidebar), (.left, .sidebar), (.right, .prompt),
            (.right, .mockup), (.down, .comments), (.left, .prompt), (.right, .mockup), (.left, .prompt),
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
        #expect(actions.activeOverlayKeys?.press(KeyChord(.a)) == false)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.promptHasKeys && actions.activeOverlayKeys == nil)

        actions.focus(.comments)
        #expect(actions.path == KeymapContext.focusedReviewPanel.path)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.promptHasKeys)

        // The page's keys are its own.
        actions.focus(.mockup)
        #expect(actions.activeOverlayKeys == nil && actions.mockupFocused)
    }

    /// In the sidebar only the outline moves: nothing is opened on the way, and leaving opens nothing.
    @Test func aSessionIsChosenWithoutOpeningWhatsPassed() throws {
        let actions = try window()
        show([.sidebar, .prompt], on: actions)
        #expect(actions.outlinedRow == nil)
        _ = actions.press(key(.left))
        #expect(actions.outlinedRow == .session(7), "the open one's")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.down)) == true)
        #expect(actions.outlinedRow == .session(7), "the last one")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.up)) == true)
        #expect(actions.outlinedRow == .session(8) && actions.selection == 7)
        _ = actions.press(key(.right))
        #expect(actions.promptHasKeys && actions.selection == 7 && actions.outlinedRow == nil)
        _ = actions.press(key(.left))
        #expect(actions.outlinedRow == .session(7), "from the open one again")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.up)) == true)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.return)) == true)
        #expect(actions.selection == 8 && actions.promptHasKeys)
        // On the open one's, it only goes back.
        _ = actions.press(key(.left))
        #expect(actions.activeOverlayKeys?.press(KeyChord(.return)) == true)
        #expect(actions.selection == 8 && actions.promptHasKeys)
        // One that's gone gives the outline back to the open one's.
        _ = actions.press(key(.left))
        #expect(actions.activeOverlayKeys?.press(KeyChord(.down)) == true)
        actions.store.sessions.removeAll { $0.key == 7 }
        #expect(actions.outlinedRow == .session(8))
    }

    /// The daemon's state from the protocol fixture, with `cards` chosen.
    private func state(cards: SessionCards) throws -> DaemonState {
        let fixture = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appending(path: "../../PitonKit/Tests/Fixtures/daemon.json")
        let line = try JSONDecoder().decode(JSON.self, from: Data(contentsOf: fixture))
        guard case .object(var state)? = line["state"], let settings = state["settings"]?.array else {
            throw CancellationError()
        }
        state["settings"] = .array(
            settings.map { setting in
                guard setting["key"]?.string == LayoutPreferences.sessionCardsKey, case .object(var fields) = setting
                else { return setting }
                fields["value"] = .string(cards.rawValue)
                return .object(fields)
            })
        return try JSON.object(state).decode(DaemonState.self)
    }

    /// → and ← expand and collapse the pile the outline is in, from any of its cards; ↩ opens a covered one as any other.
    @Test func aPileOfShippedSessionsIsExpandedAndCollapsed() throws {
        let actions = try window()
        let shipped: [String: JSON] = ["stage": .string("shipped")]
        actions.store.sessions = [
            try liveSession(.idle),
            try liveSession(.idle, shipped.merging(["key": .integer(8)]) { $1 }),
            try liveSession(.idle, shipped.merging(["key": .integer(9)]) { $1 }),
        ]
        let epic = SessionGroup.Parent(id: "github:me/app#10", reference: "#10", title: "Epic", kind: .epic)
        actions.store.sessionGroups = [
            SessionGroup(
                parent: epic, chat: nil, createdAt: 1, children: [.session(8), .session(9), .session(7)])
        ]
        @MainActor func covered() -> [SessionKey] {
            actions.sessionList.projects.flatMap(\.rows).flatMap { row -> [SessionKey] in
                switch row {
                case .session: []
                case .group(_, let lines): lines.compactMap(\.covers)
                }
            }
        }
        show([.sidebar, .prompt], on: actions)
        _ = actions.press(key(.left))
        #expect(actions.outlinedRow == .session(7) && covered() == [8, 9])
        #expect(actions.activeOverlayKeys?.press(KeyChord(.right)) == true)
        #expect(covered() == [8, 9], "the open one is in no pile")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.up)) == true)
        #expect(actions.outlinedRow == .session(9), "a covered one")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.right)) == true)
        #expect(covered().isEmpty && actions.outlinedRow == .session(9) && actions.selection == 7)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.up)) == true)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.left)) == true)
        #expect(covered() == [8, 9] && actions.outlinedRow == .session(8))
        #expect(actions.activeOverlayKeys?.press(KeyChord(.return)) == true)
        #expect(actions.selection == 8 && covered() == [8, 9], "opened, it stays covered")
        for next: SessionKey in [9, 7] {
            actions.perform(.selectNextSession, on: KeymapContext.app.path)
            #expect(actions.selection == next && covered() == [8, 9], "through the covered ones, as they're drawn")
        }
        // A click opens it too, but where that takes the list away.
        let pile = try #require(actions.sessionList.pile(holding: 8))
        actions.listPlace = .alone
        actions.press(covered: 8, in: pile)
        #expect(covered().isEmpty && actions.selection == 7)
        actions.collapse(pile)
        actions.listPlace = .beside
        actions.press(covered: 8, in: pile)
        #expect(covered().isEmpty && actions.selection == 8)
        actions.collapse(pile)
        // Compact cards are one line already.
        actions.store.daemon = try state(cards: .compact)
        #expect(covered().isEmpty)
        actions.store.daemon = try state(cards: .normal)
        #expect(covered() == [8, 9])
    }

    @Test func aWidgetIsChosenAndExpanded() throws {
        let actions = try window()
        let views = show([.sidebar, .prompt, .widgets], on: actions)
        let extended = { (widget: SessionWidget) in
            actions.store.widgetModes.extended(widget, in: 7, defaults: [])
        }
        _ = actions.press(key(.right))
        #expect(actions.outlinedWidget == .work && actions.typingBox == nil && !actions.promptHasKeys)
        for (chord, widget) in [
            (KeyChord(.up), SessionWidget.work), (KeyChord(.down), .context), (KeyChord(.down), .environment),
            (KeyChord(.down), .environment), (KeyChord(.up), .context),
        ] {
            #expect(actions.activeOverlayKeys?.press(chord) == true)
            #expect(actions.outlinedWidget == widget)
        }
        #expect(actions.activeOverlayKeys?.press(KeyChord(.space)) == true)
        #expect(extended(.context) && actions.outlinedWidget == .context, "it stays there")
        #expect(actions.activeOverlayKeys?.press(KeyChord(.return)) == true)
        #expect(!extended(.context))
        _ = actions.press(key(.left))
        #expect(actions.promptHasKeys && actions.outlinedWidget == nil)
        // One with no other form has nothing to expand.
        _ = actions.press(key(.right))
        #expect(actions.activeOverlayKeys?.press(KeyChord(.space)) == true)
        #expect(actions.outlinedWidget == .work && !extended(.work))
        // They go as the panel comes, and the focus with them.
        actions.roomMeasured(.roomy)
        actions.openReviewPanel(.newest, of: 7)
        #expect(actions.promptHasKeys)
        actions.unregister(areaView: try #require(views[.widgets]))
        #expect(actions.promptHasKeys)
    }

    /// An iPad's widgets are out of sight: the key slides them in, and the keys that go back put them away.
    @Test func onAnIPadTheWidgetsSlideIn() throws {
        let actions = try window(device: .ipad)
        show([.sidebar, .prompt], on: actions)
        for back in [KeyChord(.escape), key(.left)] {
            _ = actions.press(key(.right))
            #expect(actions.contextShown && actions.outlinedWidget == .work)
            // As the layout does once they're in.
            actions.modals.push(actions.widgetsModal) { actions.contextShown = false }
            #expect(actions.activeOverlayKeys?.press(KeyChord(.down)) == true)
            #expect(actions.outlinedWidget == .context)
            #expect(actions.activeOverlayKeys?.press(back) == true)
            #expect(!actions.contextShown && !actions.promptMayFocus(in: nil), "they're still over the box")
            actions.modals.remove(actions.widgetsModal)
            #expect(actions.promptHasKeys && actions.promptMayFocus(in: nil))
        }
        // The layout may take them off before the focus is back.
        _ = actions.press(key(.right))
        #expect(!actions.promptMayFocus(in: nil), "before they're over it, too")
        actions.modals.push(actions.widgetsModal) {}
        actions.modals.remove(actions.widgetsModal)
        #expect(!actions.promptMayFocus(in: nil))
        actions.leaveArea()
        #expect(actions.promptMayFocus(in: nil))
        // Put away by a swipe, too.
        _ = actions.press(key(.right))
        actions.contextShown = false
        #expect(actions.promptHasKeys)
        // Slid in by a swipe, they have no keys.
        actions.contextShown = true
        #expect(actions.outlinedWidget == nil)
    }

    @Test func aSessionChosenOtherwiseStartsInItsPromptBox() throws {
        let actions = try withPanel()
        for area in [FocusArea.sidebar, .mockup] {
            actions.select(7)
            actions.focus(area)
            actions.select(8)
            #expect(actions.focusedArea(in: nil) == .prompt, "\(area)")
        }
    }

    @Test func anAreaThatGoesGivesItBack() throws {
        let actions = try window()
        let views = show([.sidebar, .prompt, .widgets], on: actions)
        actions.focus(.sidebar)
        actions.unregister(areaView: try #require(views[.sidebar]))
        #expect(actions.promptHasKeys)
        // Another view of the same area came first.
        actions.focus(.widgets)
        show([.widgets], on: actions)
        actions.unregister(areaView: try #require(views[.widgets]))
        #expect(actions.focusedArea(in: nil) == .widgets)
    }

    /// A stopped session has no prompt box to have the arrows: they scroll its conversation, and Esc has nowhere to go.
    @Test func aStoppedSessionsConversationIsScrolled() throws {
        let actions = handler()
        actions.store.sessions = [try stoppedSession()]
        actions.select(7)
        show([.sidebar, .prompt], on: actions)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.up)) == true)
        #expect(actions.conversationRequest?.ask == .lines(-1))
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == false)
        _ = actions.press(key(.left))
        #expect(actions.focusedArea(in: nil) == .sidebar)
        #expect(actions.activeOverlayKeys?.press(KeyChord(.escape)) == true)
        #expect(actions.focusedArea(in: nil) == .prompt)
    }

    @Test func overTheWindowOnlyThePanelsAreasAreThere() throws {
        let actions = try withPanel()
        actions.perform(.reviewPanel(.toggleFullWindow))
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
        actions.store.chats = [ChatEntry(chat: 2, subject: .project(.at("/p/app")), name: "app")]
        actions.float(.chat(2))
        let modal = UUID()
        actions.modals.push(modal) {}
        actions.floatingModal = modal
        #expect(actions.promptHasKeys && !actions.showsFocus(.sidebar, in: nil) && actions.outlinedRow == nil)
        _ = actions.press(key(.left))
        #expect(actions.showsFocus(.prompt, in: modal), "the sidebar is under it")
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
        show([.sidebar, .prompt], on: actions)
        actions.focus(.sidebar)
        let question = try QuestionCardTests.command()
        let place = QuestionPlace(session: 7, modal: nil)
        let card = QuestionCardModel(
            question, at: place, store: actions.store, actions: actions, boxIsEmpty: { true }, layout: { .keys })
        card.appear()
        #expect(actions.answering == nil && actions.focusedArea(in: nil) == .sidebar)
        actions.focus(.prompt)
        #expect(actions.answering === card && !actions.promptHasKeys)
        _ = actions.press(key(.left))
        #expect(actions.focusedArea(in: nil) == .sidebar && actions.answering == nil)
        _ = actions.press(key(.right))
        #expect(actions.answering === card, "as it was left")
        // Out of an area by its own keys too.
        for chord in [KeyChord(.escape), KeyChord(.return)] {
            actions.focus(.sidebar)
            #expect(actions.activeOverlayKeys?.press(chord) == true)
            #expect(actions.answering === card, "\(chord)")
        }
        actions.returnToPrompt()
        #expect(actions.promptHasKeys)
        // A click on it from elsewhere brings the focus.
        actions.focus(.sidebar)
        actions.answer(at: place)
        #expect(actions.answering === card)
    }

    /// A message's text selected in another area's stead: its conversation is the prompt box's.
    @Test func selectedTextBringsItToThePromptBox() throws {
        for actions in [try window(), try withPanel()] {
            show([.sidebar, .prompt], on: actions)
            for area in [FocusArea.sidebar, .prompt] + (actions.reviewPanel == nil ? [.widgets] : [.comments, .mockup])
            {
                actions.focused = .app
                actions.focus(area)
                actions.focused = .conversation
                #expect(actions.focusedArea(in: nil) == .prompt, "\(area)")
            }
        }
    }

    /// A stopped session's find bar is typed in, though there's no prompt box: its keys are its own while it's open.
    @Test func findOnAStoppedSessionHasItsKeys() throws {
        let actions = handler()
        actions.store.sessions = [try stoppedSession()]
        actions.select(7)
        show([.sidebar, .prompt], on: actions)
        actions.focus(.sidebar)
        actions.perform(.findInSession)
        actions.focused = .findBar
        #expect(actions.focusedArea(in: nil) == .prompt && actions.path.last == .findBar)
        #expect(actions.press(KeyChord(.return, [.shift])) == .run(.findNext))
        #expect(actions.activeOverlayKeys == nil, "the arrows are the field's")
        _ = actions.press(key(.left))
        #expect(actions.focusedArea(in: nil) == .sidebar)
        _ = actions.press(key(.right))
        #expect(actions.focusedArea(in: nil) == .prompt)
        #expect(actions.closeFindBar())
        actions.focused = .app
        #expect(actions.activeOverlayKeys?.press(KeyChord(.down)) == true, "they scroll again")
    }

    /// A flag's note is over the prompt box: writing it brings the focus there, and leaving it ends it.
    @Test func aFlagsNoteIsThePromptBoxs() throws {
        let actions = try window()
        show([.sidebar, .prompt, .widgets], on: actions)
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
        for area in [FocusArea.widgets, .sidebar] {
            actions.focus(area)
            actions.editNote(of: try #require(actions.store.sessions.first))
            let edit = try #require(actions.editingNote)
            #expect(actions.focusedArea(in: nil) == .prompt && edit.focused)
            _ = actions.press(key(.left))
            #expect(actions.focusedArea(in: nil) == .sidebar && !edit.focused)
            edit.end()
        }
    }
}
