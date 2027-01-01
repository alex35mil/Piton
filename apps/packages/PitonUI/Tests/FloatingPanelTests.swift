import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit
@testable import PitonUI

#if os(macOS)
    import AppKit
#endif

/// The floating panel: what it shows over the window, and that the keys act on it while it's in front.
@MainActor
struct FloatingPanelTests {
    private let project = ChatSubject.project(.at("/p/app"))

    /// A window on session 7, with session 8 and the project's chat to open over it.
    private func window() throws -> ActionHandler {
        let actions = handler()
        actions.store.sessions = [try liveSession(.idle), try liveSession(.needsInput, ["key": .integer(8)])]
        actions.store.chats = [ChatEntry(chat: 2, subject: project, name: "app")]
        actions.select(7)
        return actions
    }

    /// The panel joins the window's modals, as its view does.
    private func open(_ screen: SessionScreen, in actions: ActionHandler) -> UUID {
        let modal = UUID()
        actions.float(screen)
        actions.modals.push(modal) { [weak actions] in actions?.closeFloating() }
        actions.floatingModal = modal
        return modal
    }

    private func draft(_ key: String, _ text: String) throws -> Draft {
        try JSON.object([
            "key": .string(key), "text": MessageText(text).json, "updated_at": .integer(5),
            "project": ProjectRef.at("/p/app").json,
            "target": NewSession(project: .at("/p/app"), checkout: .source).target.json,
        ]).decode(Draft.self)
    }

    /// Two projects that had one folder: a new prompt's chats are its own project's, whichever the list has first, and still
    /// when its draft is gone.
    @Test func aNewPromptsChatsAreItsProjects() throws {
        let first = ProjectRef(id: 1, name: "app", path: "/p/app")
        let second = ProjectRef(id: 2, name: "app", path: "/p/app")
        let new = { (project: ProjectRef) in
            NewSession(project: .known(project.id, host: "h"), checkout: .source)
        }
        let saved = try JSON.object([
            "key": .string("d"), "text": MessageText("Fix it").json, "updated_at": .integer(5), "project": first.json,
            "target": new(first).target.json,
        ]).decode(Draft.self)
        let prompts: [(NewPrompt, ChatID)] = [
            (NewPrompt(session: new(second)), 12), (try #require(NewPrompt(draft: saved)), 11),
        ]
        for chats in [[first, second], [second, first]] {
            for (prompt, chat) in prompts {
                let actions = handler()
                let store = actions.store
                store.chats = chats.map { ChatEntry(chat: 10 + $0.id, subject: .project($0), name: "app's agent") }
                // No draft, as after it was emptied on another device.
                actions.selected = .newSession(prompt.current(in: []))
                let project = try #require(store.projectOfChat(for: actions.chatFocus))
                #expect(store.chat(of: project)?.chat == chat, "Project's Chat")
                #expect(store.floatingChat(for: actions.chatFocus) == chat, "the floating chat")
            }
        }
    }

    /// Runs `chord` on ⌘T's row for `id`.
    private func pick(_ id: String, _ chord: KeyChord, in actions: ActionHandler) {
        actions.switchingSession = true
        let model = PickerModel(SessionPicker.page(handler: actions), keymap: actions.keymap)
        let modal = UUID()
        actions.modals.push(modal) {}
        actions.register(picker: model, id: modal, close: {})
        model.select(id)
        #expect(actions.pressInPicker(chord))
        actions.modals.remove(modal)
        actions.unregister(picker: modal)
        #expect(!actions.switchingSession, "the picker closes")
    }

    // MARK: What it shows

    /// From the window, ⌘T's ↩ shows a row there and ⌘↩ shows it over the window, which stays; Esc is back to it.
    @Test func switchSessionOpensInTheWindowOrOverIt() throws {
        let actions = try window()
        pick("session:8", KeyChord(.return, [.command]), in: actions)
        #expect(actions.selected == .session(7) && actions.floating == .session(8))
        actions.closeFloating()
        #expect(actions.selected == .session(7))
        pick("chat:2", KeyChord(.return, [.command]), in: actions)
        #expect(actions.selected == .session(7) && actions.floating == .chat(2))
        actions.closeFloating()
        pick("session:8", KeyChord(.return), in: actions)
        #expect(actions.selected == .session(8) && actions.floating == nil)
    }

    /// Inside the panel, ⌘T switches what it shows, sessions and chats alike, with either key; the window stays.
    @Test func switchSessionInsideThePanelSwitchesThePanel() throws {
        let actions = try window()
        _ = open(.chat(2), in: actions)
        #expect(actions.press(KeyChord(.t, [.command])) == .run(.switchSession))
        pick("session:8", KeyChord(.return), in: actions)
        #expect(actions.selected == .session(7) && actions.floating == .session(8))
        pick("chat:2", KeyChord(.return, [.command]), in: actions)
        #expect(actions.selected == .session(7) && actions.floating == .chat(2))
    }

    /// What the window shows is never in the panel too: choosing it closes the panel, and so does the window coming to
    /// show what the panel has.
    @Test func nothingIsOnScreenTwice() throws {
        let actions = try window()
        actions.float(.session(7))
        #expect(actions.floating == nil)
        actions.float(.session(8))
        actions.show(.session(7))
        #expect(actions.floating == nil && actions.selected == .session(7), "back to the window's own")
        actions.float(.session(8))
        actions.select(8)
        #expect(actions.floating == nil && actions.selected == .session(8))
        // A draft is the same one whatever its choices are.
        let prompt = NewPrompt(draft: try draft("d", "Fix it"))!
        var chosen = prompt
        chosen.session.runtime = .host
        actions.selected = .newSession(prompt)
        actions.float(.newSession(chosen))
        #expect(actions.floating == nil)
    }

    /// Open in Window moves what the panel shows; a draft goes with what the host has for it now.
    @Test func openInWindowMovesWhatThePanelShows() throws {
        let actions = try window()
        #expect(!actions.canRun(.openFloatingInWindow, on: [.app, .floatingPanel]))
        let modal = open(.session(8), in: actions)
        actions.focused = .prompt
        #expect(actions.press(KeyChord(.return, [.control])) == .run(.openFloatingInWindow), "from its prompt box")
        #expect(actions.selected == .session(8) && actions.floating == nil)
        actions.modals.remove(modal)

        actions.float(.newSession(NewPrompt(draft: try draft("d", "Fix"))!))
        actions.store.drafts = [try draft("d", "Fix the login")]
        actions.openFloatingInWindow()
        guard case .newSession(let shown) = actions.selected else {
            Issue.record("\(String(describing: actions.selected))")
            return
        }
        #expect(shown.text == "Fix the login" && shown.saved)

        // Emptied in the panel, so the host has none: its old text doesn't come along. One never saved keeps its own.
        actions.selected = .session(7)
        actions.float(.newSession(shown))
        actions.store.drafts = []
        actions.openFloatingInWindow()
        guard case .newSession(let emptied) = actions.selected else {
            Issue.record("\(String(describing: actions.selected))")
            return
        }
        #expect(emptied.id == shown.id && emptied.text.isEmpty)
        let unsaved = NewPrompt(session: shown.session, text: "/task #12")
        #expect(unsaved.current(in: []).text == "/task #12")
        #expect(shown.current(in: [try draft("d", "Newer")]).text == "Newer", "a picker that was open meanwhile")
    }

    /// A draft sent from the panel becomes its session there, unless the panel closed or shows something else by then.
    @Test func aSentDraftBecomesItsSessionInThePanel() throws {
        let actions = try window()
        let prompt = NewPrompt(draft: try draft("d", "Fix it"))!
        actions.float(.newSession(prompt))
        actions.floatCreated(.session(9), from: prompt)
        #expect(actions.floating == .session(9) && actions.selected == .session(7))
        actions.closeFloating()
        actions.floatCreated(.session(9), from: prompt)
        #expect(actions.floating == nil, "closed meanwhile")
        actions.float(.chat(2))
        actions.floatCreated(.session(9), from: prompt)
        #expect(actions.floating == .chat(2))
    }

    /// The panel closes once its session is gone; one just created, not listed yet, waits.
    @Test func thePanelClosesOnceItsSessionIsGone() throws {
        let actions = try window()
        func update(_ change: () -> Void) {
            let old = actions.floatingListing
            change()
            actions.floatingListingChanged(from: old, to: actions.floatingListing)
        }
        update { actions.float(.session(8)) }
        update { actions.float(.session(9)) }
        #expect(actions.floating == .session(9), "created, not listed yet")
        update { actions.float(.session(8)) }
        update { actions.store.sessions.removeAll { $0.key == 8 } }
        #expect(actions.floating == nil)
    }

    /// The new-session flow and its prompt are the window's: the panel over them closes.
    @Test func aNewSessionClosesThePanel() throws {
        let actions = try window()
        actions.float(.session(8))
        actions.create(in: "/p/app")
        #expect(actions.floating == nil && actions.picking != nil)
    }

    // MARK: Its keys

    /// Stop, Clear Context, scrolling, and the session action picker act on the panel's session, never on the one behind
    /// it.
    @Test func theKeysActOnThePanel() throws {
        let actions = try window()
        #expect(actions.canRun(.stopSession))
        actions.store.sessions.append(try stoppedSession(["key": .integer(9)]))
        let modal = open(.session(9), in: actions)
        #expect(!actions.canRun(.stopSession), "stopped already: not the live one behind it")
        actions.perform(.scrollToBottom, on: KeymapContext.conversation.path)
        #expect(actions.conversationRequest?.session == 9, "a stopped one's conversation is read")
        #expect(actions.sessionMenuTarget == .session(9))
        actions.modals.remove(modal)

        _ = open(.session(8), in: actions)
        actions.perform(.scrollToBottom, on: KeymapContext.conversation.path)
        #expect(actions.conversationRequest?.session == 8)
        actions.perform(.stopSession)
        #expect(actions.dialog != nil)
    }

    /// Esc in the panel's find bar closes the bar; the next one is the panel's.
    @Test func escapeClosesThePanelsFindBarFirst() throws {
        let actions = try window()
        _ = open(.session(8), in: actions)
        actions.perform(.findInSession)
        #expect(actions.finder(8).isOpen)
        for focus in [KeymapContext.findBar, .prompt] {
            actions.finder(8).open()
            actions.focused = focus
            #expect(actions.escapeBeforeModal())
            #expect(!actions.finder(8).isOpen && actions.floating == .session(8))
        }
        #expect(!actions.escapeBeforeModal(), "now the panel's")
        actions.finder(8).open()
        #expect(actions.closeFindBar() && !actions.closeFindBar(), "\u{2318}W the same")
    }

    /// Where a draft runs is changed in the panel too.
    @Test func aDraftsControlsWorkInThePanel() throws {
        let actions = try window()
        let path = KeymapContext.newSessionPrompt.path
        #expect(!actions.canRun(.changeCheckout, on: path))
        _ = open(.newSession(NewPrompt(draft: try draft("d", "Fix it"))!), in: actions)
        #expect(actions.canRun(.changeCheckout, on: path) && actions.canRun(.changeRuntime, on: path))
    }

    /// Over an open file, the panel's screen is in front, and the window's own isn't; closed, the file is as it was.
    @Test func thePanelIsInFrontOfTheInspector() throws {
        let actions = try window()
        actions.inspect(.file(InspectedFile(path: "a.rs", scope: .unstaged, page: .diff)))
        #expect(!actions.isFront(nil))
        let modal = open(.session(8), in: actions)
        actions.focused = .prompt
        #expect(actions.isFront(modal) && !actions.isFront(nil))
        #expect(actions.path == [.app, .floatingPanel, .conversation, .prompt])
        actions.closeFloating()
        actions.modals.remove(modal)
        #expect(actions.inspector?.session == 7 && actions.path == KeymapContext.explorer.path)
    }

    /// A diagram in the panel is its session's: it takes the window with it, where the Inspector is.
    @Test func aDiagramInThePanelIsItsSessions() throws {
        let actions = try window()
        _ = open(.session(8), in: actions)
        actions.inspect(.diagram(MarkdownDiagram(source: "graph TD\n A --> B"), .drawing))
        #expect(actions.inspector?.session == 8 && actions.selected == .session(8) && actions.floating == nil)
    }

    #if os(macOS)
        /// The link to a message's sender opens where the message is: in the panel, or in the window.
        @Test func aSendersLinkOpensWhereItsMessageIs() throws {
            let actions = try window()
            let context = RowContext(store: actions.store, session: 8, images: ImageLibrary(store: actions.store))
            context.actions = actions
            let theme = Theme(Theme.builtIn, appearance: .dark)
            let builder = RowBuilder(style: RowStyle(theme: theme, typography: theme.typography), context: context)
            func follow(_ sender: AgentMessageSender) throws {
                let message = AgentMessage(id: 1, kind: .message, from: sender, text: "Done", sentAt: 5)
                let node = builder.agentMessages([(message, nil)], fallback: nil, key: "m")
                let action = try #require(links(in: node).first)
                action()
            }
            actions.float(.session(8))
            try follow(AgentMessageSender(name: "app", session: nil, chat: 2))
            #expect(actions.floating == .chat(2) && actions.selected == .session(7))
            actions.closeFloating()
            try follow(AgentMessageSender(name: "Fix", session: 8, chat: nil))
            #expect(actions.floating == nil && actions.selected == .session(8))
        }

        /// The links' actions in a row's lines.
        private func links(in node: RowNode) -> [@MainActor () -> Void] {
            switch node {
            case .line(_, let items, _, _):
                items.compactMap { item in
                    if case .link(_, _, let action) = item { action } else { nil }
                }
            case .stack(let nodes, _): nodes.flatMap(links)
            case .card(_, _, _, let content): links(in: content)
            case .text, .message, .inset, .trailing, .box, .scroll, .images, .rule, .bar, .button, .gap: []
            }
        }
    #endif
}
