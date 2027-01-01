import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit
@testable import PitonUI

private let diagram = SessionInspector.Subject.diagram(MarkdownDiagram(source: "graph TD\n A --> B"), .drawing)

/// While the Inspector is open its context is the window's path, wherever keyboard focus was left (the hidden prompt
/// box): Esc closes it, and the window's ⌘W does too.
@MainActor
@Test func theInspectorTakesTheWindowsKeys() {
    let actions = handler()
    actions.select(7)
    actions.focused = .prompt
    #expect(actions.path == KeymapContext.prompt.path)
    actions.inspect(diagram)
    #expect(actions.path == KeymapContext.diagram.path, "the box's context gives way")
    #expect(!actions.canRun(.closeFile) && !actions.canRun(.copyFile), "a file's")
    #expect(actions.press(KeyChord(.escape)) == .run(.closeDiagram))
    #expect(actions.inspector == nil)
    #expect(actions.path == KeymapContext.prompt.path, "focus's context again")
    actions.inspect(diagram)
    #expect(actions.pressInInspector(KeyChord(.w, [.command]), textSelected: false))
    #expect(actions.inspector == nil)
    #expect(
        !actions.pressInInspector(KeyChord(.w, [.command]), textSelected: false),
        "with none open, \u{2318}W is the window's")
}

/// ⇥ toggles the Inspector's view; ⌘C copies what it shows (a diagram's source on either page); other keys go on.
@MainActor
@Test func theInspectorTogglesAndCopies() {
    let actions = handler()
    actions.select(7)
    actions.inspect(diagram)
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleDiagramView))
    #expect(actions.inspector?.subject == .diagram(MarkdownDiagram(source: "graph TD\n A --> B"), .source))
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleDiagramView))
    #expect(actions.inspector?.subject == diagram)
    // A local pasteboard: the test never replaces what the user copied.
    var copied: [String] = []
    Pasteboard.write = { copied.append($0) }
    let copies = actions.copiedInspected
    #expect(actions.pressInInspector(KeyChord(.c, [.command]), textSelected: false))
    #expect(actions.copiedInspected == copies + 1)
    #expect(copied == ["graph TD\n A --> B"])
    #expect(
        !actions.pressInInspector(KeyChord(.c, [.command]), textSelected: true),
        "a selection is the Edit menu's to copy")
    #expect(actions.copiedInspected == copies + 1)
    #expect(!actions.pressInInspector(KeyChord(.v, [.command]), textSelected: false))
}

/// The topmost picker takes its keys by what they're bound to on its page and row: ↩ and ⌘↩ run the row's entries; a
/// key bound to an action the row lacks takes the key and does nothing; → and ← go back to the field while a query
/// is typed, since their folder actions can't run then.
@MainActor
@Test func thePickerTakesItsKeys() {
    let actions = handler()
    var ran: [String] = []
    let folder = PickerItem(
        id: "apps", title: "apps", kind: .folder, actions: [PickerAction(.toggleFolder) { ran.append("toggle") }],
        tree: .init(depth: 0, parent: nil, kind: .branch(open: false)))
    let project = PickerItem(
        id: "p", title: "Piton", kind: .project,
        actions: [
            PickerAction(.chooseProject) { ran.append("choose") },
            PickerAction(.openPromptInNewWorker) { ran.append("new worker") },
        ])
    let model = PickerModel(
        PickerPage(
            context: .projectPicker, title: "Projects", sections: [PickerSection(nil, items: [project, folder])],
            toggle: { _, _ in ran.append("opened") }),
        keymap: actions.keymap)
    let id = UUID()
    actions.modals.push(id) {}
    actions.register(picker: model, id: id, close: {})
    #expect(actions.pressInPicker(KeyChord(.return, [.command])))
    // ⌥↩ is the source's: this row has none. Taken, nothing runs.
    #expect(actions.pressInPicker(KeyChord(.return, [.option])))
    #expect(ran == ["new worker"])
    model.move(1)
    #expect(actions.pressInPicker(KeyChord(.right)))
    #expect(ran == ["new worker", "opened"])
    model.query = "a"
    #expect(!actions.pressInPicker(KeyChord(.right)), "the caret's while a query is typed")
    #expect(!actions.pressInPicker(KeyChord(.n, [.command])), "the window's")
}

@MainActor
@Test func trackerTabKeysOnlySwitchVisibleTabs() {
    let actions = handler()
    var current = "priority"
    func page() -> PickerPage {
        PickerPage(
            context: .trackerPicker, title: "Tracker", sections: [],
            menu: [PickerAction(.changeProject) {}],
            tabs: PickerTabs(
                [PickerTab(id: "priority", title: "Priority"), PickerTab(id: "recent", title: "Recent")],
                current: current, switched: { current = $0 }))
    }
    let model = PickerModel(page(), keymap: actions.keymap)
    let id = UUID()
    actions.modals.push(id) {}
    actions.register(picker: model, id: id, close: {})
    #expect(actions.pressInPicker(KeyChord(.tab)) && current == "recent")
    model.update(page())
    model.query = "fix"
    #expect(model.tabs == nil)
    for chord in [KeyChord(.left), KeyChord(.right), KeyChord(.tab), KeyChord(.tab, [.shift])] {
        #expect(!actions.pressInPicker(chord))
    }
    #expect(current == "recent" && model.query == "fix")
    model.query = ""
    #expect(model.tabs?.current == "recent")
    #expect(model.open(.picker))
    #expect(!actions.pressInPicker(KeyChord(.tab, [.shift])))
    #expect(actions.pressInPicker(KeyChord(.w, [.command])) && model.menu == nil)
    #expect(actions.pressInPicker(KeyChord(.tab, [.shift])) && current == "priority")
}

/// A project row's ↩ is Choose Project, titled with where the trigger goes; the other ways to start follow, without
/// the one ↩ already is.
@MainActor
@Test func aProjectRowSaysWhereReturnGoes() {
    let store = Store(
        endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)
    let project = ProjectEntry(path: "/p/app", name: "app")
    func rows(_ goal: NewSessionFlow.Goal) -> [(AppAction, String)] {
        let flow = NewSessionPickerModel(
            store: store, start: PickerStart(goal: goal, start: .projects(selected: nil)), open: { _ in },
            showSession: { _ in }, close: {})
        return flow.projectActions(project, choose: goal).map { ($0.action, $0.title) }
    }
    let prompt = rows(.prompt(.newWorker))
    #expect(prompt.first?.0 == .chooseProject && prompt.first?.1 == "Empty Prompt in New Worker")
    #expect(
        prompt.map(\.0).dropFirst() == [
            .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker,
        ])
    let tracker = rows(.tracker)
    #expect(tracker.first?.1 == "Pick Tracker Issue…")
    #expect(
        tracker.map(\.0).dropFirst() == [
            .openPromptInNewWorker, .openPromptInSource, .openPromptInExistingWorker,
        ])
}

/// The "in current project" triggers need a project on screen.
@MainActor
@Test func currentProjectTriggersNeedAProject() {
    let actions = handler()
    #expect(!actions.canRun(.startSessionInCurrentProject) && !actions.canRun(.startSessionFromTrackerInCurrentProject))
    #expect(actions.shownProject == nil)
}

/// Each question about a session opens in the window's dialog, and closing it leaves none: stop, rename, delete, the
/// worker's deletion, and Refresh Credentials.
@MainActor
@Test func sessionQuestionsOpenTheWindowsDialog() throws {
    let actions = handler()
    let session = try stoppedSession()
    let opens: [() -> Void] = [
        { actions.confirmStop(session) },
        { actions.confirmRestart(session, losing: Unfinished(working: true, needsInput: false, queued: 0)) },
        { actions.rename(session) },
        { actions.confirmDelete(session) },
        { actions.confirmDeleteWorker(of: session) },
        // The action runs only while connected: what it opens.
        { actions.refreshCredentials() },
    ]
    for open in opens {
        #expect(actions.dialog == nil)
        open()
        let dialog = try #require(actions.dialog)
        dialog.cancel()
        #expect(actions.dialog == nil, "its cancel closes it")
    }
}

/// Stop Session's key asks only about the active session: with none, no dialog opens.
@MainActor
@Test func stopSessionNeedsAnActiveSession() {
    let actions = handler()
    #expect(!actions.canRun(.stopSession))
    actions.perform(.stopSession, on: actions.path)
    #expect(actions.dialog == nil)
}

/// The question before a restart names only what it loses.
@Test func aRestartsQuestionNamesWhatItLoses() {
    #expect(
        Unfinished(working: true, needsInput: false, queued: 0).losses == "the agent's current work stops")
    #expect(
        Unfinished(working: true, needsInput: true, queued: 2).losses
            == "the agent's current work stops, its open question closes, and 2 queued messages are dropped")
    #expect(Unfinished(working: false, needsInput: false, queued: 1).losses == "a queued message is dropped")
}

/// Marking the session on screen unread closes it: left there, coming back to the app would read it again. Marking
/// another leaves the screen as it is.
@MainActor
@Test func markingASessionUnreadClosesIt() {
    let actions = handler()
    #expect(!actions.canRun(.markSessionUnread), "none selected")
    actions.select(7)
    actions.markUnread(8)
    #expect(actions.selection == 7)
    actions.markUnread(7)
    #expect(actions.selected == nil)
}

/// Mark as Unread acts on what's in front: the floating panel over the selection, and nothing when its chat never ran,
/// rather than the session hidden behind it.
@MainActor
@Test func markAsUnreadActsOnWhatIsInFront() throws {
    let actions = handler()
    let session = try stoppedSession()
    let ran = ChatEntry(chat: 2, subject: .project(.at("/p/app")), name: "app", session: session)
    actions.store.chats = [ran, ChatEntry(chat: 3, subject: .project(.at("/p/site")), name: "site")]
    actions.selected = .chat(2)
    #expect(actions.sessionInFront?.key == session.key)
    actions.float(.chat(3))
    #expect(actions.sessionInFront == nil)
    actions.selected = nil
    actions.float(.chat(2))
    #expect(actions.sessionInFront?.key == session.key)
    actions.markUnread(session.key)
    #expect(actions.floating == nil, "it closes")
}

private func result(_ place: SearchResult.Place) -> SearchResult {
    SearchResult(
        session: 7, place: place, title: "Test builds", project: .at("/p/app"),
        message: MessageRef(role: .user, at: 5), text: "signing past the firewall")
}

/// A chip's session opens where the user is, also from a box whose session isn't made yet: its own screen while the list has
/// it, else its conversation to read, and a deleted one says so.
@MainActor
@Test func aReferencedSessionOpensOrSaysItsGone() throws {
    let actions = handler()
    actions.store.sessions = [try stoppedSession()]
    actions.store.chats = [ChatEntry(chat: 3, subject: .project(.at("/p/app")), name: "app")]
    actions.show(.agent(.session(7), name: "Test builds"), of: nil)
    #expect(actions.selected == .session(7))
    actions.show(.agent(.chat(3), name: "app"), of: 7)
    #expect(actions.selected == .chat(3))
    actions.float(.session(7))
    actions.show(.agent(.chat(3), name: "app"), of: 7)
    #expect(actions.floating == nil && actions.selected == .chat(3), "never there twice")
    actions.select(7)
    actions.inspect(diagram, of: 7)
    actions.float(.chat(3))
    actions.show(.agent(.session(7), name: "Test builds"), of: nil)
    #expect(actions.floating == nil && actions.inspector == nil, "not left under what the Inspector shows of it")
    actions.select(chat: 3)
    actions.float(.session(7))
    let archived = FoundSession(session: 9, place: .archived, title: nil, project: .at("/p/app"))
    actions.show(archived, named: "Fix login")
    let past = PastConversation(session: 9, title: "Fix login", project: .at("/p/app"), stopped: .archived)
    #expect(actions.floating == .past(past) && actions.selected == .chat(3), "in the panel, while it's open")
    #expect(actions.dialog == nil)
    actions.show(nil, named: "Fix login")
    #expect(actions.dialog != nil && actions.floating == .past(past))
}

/// A search's result opens where its session is, read from its file when no agent runs it: nothing starts. One the list
/// doesn't have opens as itself.
@MainActor
@Test func aSearchResultOpensItsSession() throws {
    let actions = handler()
    actions.store.sessions = [try stoppedSession()]
    actions.open(result(.session), words: ["sign"])
    #expect(actions.selected == .session(7))
    #expect(actions.watched == WatchedConversation(session: 7, kind: .stopped))
    actions.store.sessions = [try liveSession(.idle)]
    #expect(actions.watched == WatchedConversation(session: 7, kind: .live))
    actions.store.sessions = []
    #expect(actions.watched == nil)
    actions.open(result(.chat(3)), words: [])
    #expect(actions.selected == .chat(3))
    actions.open(result(.archived), words: [])
    guard case .past(let past)? = actions.selected else {
        Issue.record("expected a past conversation, got \(String(describing: actions.selected))")
        return
    }
    #expect(past.stopped == .archived && past.title == "Test builds")
    #expect(actions.watched == WatchedConversation(session: 7, kind: .stopped))
    #expect(actions.selectedSession == nil && actions.shownProject?.path == "/p/app")
    #expect(!actions.canRun(.showSessionActions), "it can only be read")
    actions.open(result(.file("/s/a.jsonl", resumable: false)), words: [])
    #expect(!actions.canRun(.showSessionActions), "its checkout is gone")
    // A file whose checkout is there resumes by the keyboard too.
    actions.open(result(.file("/s/a.jsonl", resumable: true)), words: [])
    #expect(actions.selected != .past(past))
    let target = try #require(actions.sessionMenuTarget)
    #expect(SessionMenu.entries(for: target, actions: actions).map(\.id) == ["resume"])
    #expect(actions.canRun(.showSessionActions))
}

/// Find is the conversation's in front: a stopped session's too, not a screen's without one. Its bar goes with its
/// conversation, and the keys for its matches need some.
@MainActor
@Test func findIsTheConversationsInFront() throws {
    let actions = handler()
    #expect(!actions.canRun(.findInSession), "nothing selected")
    actions.store.sessions = [try stoppedSession()]
    actions.select(7)
    // Nothing in it takes the focus: its keys work all the same.
    for focus in [KeymapContext.app, .sessionList] {
        actions.focused = focus
        #expect(actions.press(KeyChord(.up, [.option, .command])) == .run(.scrollLinesUp))
        #expect(actions.conversationRequest?.session == 7)
        #expect(actions.press(KeyChord(.d, [.shift, .command])) == .run(.toggleMessage))
        #expect(actions.conversationRequest?.ask == .toggleMessage)
    }
    actions.focused = .app
    #expect(actions.press(KeyChord(.f, [.command])) == .run(.findInSession))
    let finder = actions.finder(7)
    #expect(finder.isOpen && actions.finding)
    #expect(!actions.canRun(.findNext) && !actions.canRun(.findPrevious), "no matches yet")
    let focus = finder.focusRequests
    actions.perform(.findInSession)
    #expect(finder.focusRequests == focus + 1, "again: the field takes the keys back")
    actions.inspect(diagram)
    #expect(!actions.canRun(.findInSession), "covered")
    actions.inspector = nil
    actions.focused = .findBar
    #expect(actions.press(KeyChord(.escape)) == .run(.closeFind))
    #expect(!finder.isOpen)
    // From the prompt box too, unless a queued message is edited in it; ⌘W closes the bar, not the window.
    actions.perform(.findInSession)
    actions.focused = .prompt
    actions.promptBox.editing = true
    #expect(actions.press(KeyChord(.escape)) == .run(.cancelEdit))
    actions.promptBox.editing = false
    #expect(actions.press(KeyChord(.escape)) == .run(.closeFind) && !finder.isOpen)
    #expect(!actions.closeFindBar(), "none open: the window's")
    actions.perform(.findInSession)
    #expect(actions.closeFindBar() && !finder.isOpen)
    actions.focused = .app
    actions.perform(.findInSession)
    actions.selected = nil
    #expect(!finder.isOpen, "left with its conversation")
    #expect(actions.finder(7) !== finder)
    actions.store.chats = [
        ChatEntry(chat: 3, subject: .project(.at("/p/app")), name: "app", session: try stoppedSession())
    ]
    actions.float(.chat(3))
    #expect(actions.canRun(.findInSession, on: [.app]), "the floating panel's")
}

/// A result opened from the search view takes the window: the floating panel over it closes. Its marks go with Esc,
/// wherever the focus is, and leave the prompt box its focus.
@MainActor
@Test func aSearchResultOpensInTheWindow() throws {
    let actions = handler()
    actions.store.sessions = [try stoppedSession()]
    actions.store.chats = [ChatEntry(chat: 3, subject: .project(.at("/p/app")), name: "app")]
    actions.select(chat: 5)
    actions.float(.chat(3))
    actions.open(result(.session), words: ["sign"])
    #expect(actions.selected == .session(7) && actions.floating == nil)
    #expect(actions.finder(7).isActive && !actions.finding && actions.promptHasKeys)
    actions.focused = .prompt
    #expect(!actions.closeFindBar(), "no bar: ⌘W is the window's")
    #expect(actions.press(KeyChord(.escape)) == .run(.closeFind))
    #expect(!actions.finder(7).isActive)
    #expect(actions.press(KeyChord(.escape)) == .passThrough, "the box's")
}

/// Resuming a pi file's conversation puts its session where the conversation was, and nowhere once that's closed.
@MainActor
@Test func aResumedConversationTakesItsPlace() throws {
    let actions = handler()
    actions.open(result(.file("/s/a.jsonl", resumable: true)), words: [])
    let past = try #require(actions.selected)
    actions.select(chat: 3)
    actions.float(past)
    actions.showResumed(12, from: 7)
    #expect(actions.selected == .chat(3) && actions.floating == .session(12))
    actions.float(past)
    actions.closeFloating()
    actions.showResumed(12, from: 7)
    #expect(actions.selected == .chat(3) && actions.floating == nil)
    actions.selected = past
    actions.showResumed(12, from: 7)
    #expect(actions.selected == .session(12))
}

/// The Inspector is the window's: opened from a conversation that's only read in the panel, that conversation comes with
/// it, still read.
@MainActor
@Test func inspectingAPastConversationInThePanelKeepsIt() throws {
    let actions = handler()
    actions.open(result(.archived), words: [])
    let past = try #require(actions.selected)
    actions.select(chat: 3)
    actions.float(past)
    actions.finder(7).open()
    actions.inspect(diagram)
    #expect(actions.finder(7).isOpen, "on screen throughout")
    #expect(actions.floating == nil && actions.inspector != nil)
    #expect(actions.selected == past)
    #expect(actions.watched == WatchedConversation(session: 7, kind: .stopped))
}

/// The session action picker opens on what's in front: the floating panel's, else the selected session or chat; a new
/// session's prompt and no selection have none. ↩ closes it and runs the row's action.
@MainActor
@Test func theSessionActionPickerActsOnWhatIsInFront() throws {
    let actions = handler()
    let session = try stoppedSession()
    actions.store.sessions = [session]
    actions.store.chats = [ChatEntry(chat: 3, subject: .project(.at("/p/site")), name: "site")]
    #expect(!actions.canRun(.showSessionActions), "nothing selected")
    actions.selected = .newSession(NewPrompt(session: NewSession(project: .at("/p/app"), checkout: .source)))
    #expect(!actions.canRun(.showSessionActions), "not created yet")
    actions.select(session.key)
    actions.float(.chat(3))
    #expect(actions.sessionMenuTarget == .chat(3))
    actions.closeFloating()
    actions.perform(.showSessionActions, on: actions.path)
    #expect(actions.choosingSessionAction == .session(session.key))
    #expect(!actions.canRun(.showSessionActions), "open already")

    let page = SessionActionPicker.page(handler: actions, target: .session(session.key))
    let menu = SessionMenu.entries(for: .session(session.key), actions: actions)
    #expect(page.sections.flatMap(\.items).map(\.title) == menu.map(\.title), "the menu's entries")
    let model = PickerModel(page, keymap: actions.keymap)
    let id = UUID()
    actions.modals.push(id) {}
    actions.register(picker: model, id: id, close: {})
    #expect(actions.pressInPicker(KeyChord(.return)))
    #expect(actions.choosingSessionAction == nil)
    #expect(actions.dialog != nil, "Rename asks for the title")
}

/// The explorer of session 7, open in `actions` as the panel puts it in the window's modals.
@MainActor
private func openExplorer(in actions: ActionHandler) async -> ExplorerPanelModel {
    let file = ChangedFile(path: "src/a.rs", status: .modified)
    let explorer = Explorer(
        mode: .files,
        source: Explorer.Source(
            files: { CheckoutFiles(root: "/w", files: ["src/a.rs", "b.rs"]) },
            changes: { CheckoutChanges(root: "/w", unstaged: [], staged: [file]) }))
    await explorer.load()
    actions.show(explorer, of: 7)
    let model = actions.explorerShown!
    actions.modals.push(model.modal) { [weak actions] in actions?.closeExplorer() }
    return model
}

/// Over an open file the explorer comes back on that file, in either mode; Esc returns to it, and another file takes its
/// place, a diff in the layout last used.
@MainActor
@Test func theExplorerGoesToAnotherFileOverTheInspector() async {
    let actions = handler()
    actions.select(7)
    let model = await openExplorer(in: actions)
    model.explorer.show(.changes)
    await model.explorer.load()
    model.activate(model.explorer.selected!)
    #expect(actions.press(KeyChord(.tab, [.shift])) != .run(.toggleDiffLayout), "the panel is still over it")
    actions.modals.remove(model.modal)
    #expect(actions.press(KeyChord(.tab, [.shift])) == .run(.toggleDiffLayout))
    let diff = actions.inspector
    #expect(diff?.file?.page == .diff && actions.diffLayout == .sideBySide)
    actions.explore(.files)
    #expect(actions.explorerShown === model && actions.inspector == diff)
    #expect(model.explorer.selected?.target == .file(path: "src/a.rs"), "the open file")
    actions.closeExplorer()
    #expect(actions.explorerShown == nil && actions.inspector == diff, "back to the file")

    actions.inspectedText = "old"
    actions.explore(.files)
    model.explorer.move(by: 1)
    model.activate(model.explorer.selected!)
    #expect(actions.inspector?.file == InspectedFile(path: "b.rs", scope: .uncommitted, page: .text))
    #expect(actions.explorerShown == nil)
    #expect(actions.inspectedText == nil, "the last file's")
    actions.inspector = diff
    actions.explore(.changes)
    model.activate(model.explorer.selected!)
    #expect(actions.inspector == diff && actions.diffLayout == .sideBySide, "still side by side")
    // The file and its diff, without going through the layouts; the file has no layout to switch.
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleFileView))
    #expect(actions.inspector?.file?.page == .text && !actions.canRun(.toggleDiffLayout))
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleFileView))
    #expect(actions.inspector == diff && actions.diffLayout == .sideBySide)
}

/// + (⇧ or not) and - show more and fewer lines around a diff's changes, each diff by itself, once it's read; the file's
/// text has none.
@MainActor
@Test func plusAndMinusChangeADiffsContext() throws {
    let actions = handler()
    actions.select(7)
    let file = InspectedFile(path: "a.rs", scope: .unstaged, page: .diff)
    actions.inspect(.file(file))
    #expect(actions.path == KeymapContext.explorer.path)
    #expect(!actions.canRun(.showMoreContext), "not read yet")
    let side = { (count: Int) in
        CodeDiff.Side(code: HighlightedCode(lines: Array(repeating: [CodeRun(text: "a")], count: count)))
    }
    actions.inspectedDiff = try #require(
        CodeDiff(
            blocks: [.same(old: 1, new: 1, lines: 12), .changed(old: 13, removed: 1, new: 13, added: 0)],
            old: side(1), new: side(12)))
    #expect(!actions.canRun(.showLessContext), "as it opened")
    #expect(actions.press(KeyChord(.equal, [.shift])) == .run(.showMoreContext))
    #expect(actions.press(KeyChord(.equal)) == .run(.showMoreContext))
    #expect(actions.diffFoldings[file.request]?.context == 13 && !actions.canRun(.showMoreContext), "all of it")
    #expect(actions.press(KeyChord(.minus)) == .run(.showLessContext))
    #expect(actions.diffFoldings[file.request]?.context == 8)
    actions.inspector = actions.inspector?.toggled()
    #expect(!actions.canRun(.showMoreContext) && !actions.canRun(.showLessContext), "its text")
    actions.inspector = nil
    #expect(actions.diffFoldings.isEmpty, "the next one opens as usual")
}

/// Unset, a diff opens side by side where that fits; switching it holds whatever the window's width becomes. A phone's is
/// inline.
@MainActor
@Test func aDiffsLayoutFollowsTheWindowUntilSwitched() {
    let actions = handler()
    #expect(actions.diffLayout == .inline)
    actions.sidesFit = true
    #expect(actions.diffLayout == .sideBySide)
    actions.diffLayout = .inline
    #expect(actions.diffLayout == .inline)
    actions.diffLayout = .sideBySide
    actions.sidesFit = false
    #expect(actions.diffLayout == .sideBySide)

    let phone = ActionHandler(
        store: Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .iphone,
            unsent: .memory))
    phone.sidesFit = true
    #expect(phone.diffLayout == .inline)
}

/// The explorer takes its keys while it's on top; ↩ opens a file in the Inspector and closes it: out of the Inspector is
/// back to the session.
@MainActor
@Test func theExplorerOpensFilesInTheInspectorAndIsGone() async {
    let actions = handler()
    actions.select(7)
    let model = await openExplorer(in: actions)
    #expect(actions.activeOverlayKeys === model)
    #expect(!model.press(KeyChord(.escape)), "the modal stack's")
    #expect(model.press(KeyChord(.return)))
    let whole = InspectedFile(path: "b.rs", scope: .uncommitted, page: .text)
    #expect(actions.inspector?.file == whole)
    #expect(actions.explorerShown == nil)
    actions.modals.remove(model.modal)
    #expect(actions.activeOverlayKeys == nil)
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleFileView))
    #expect(actions.inspector?.file?.request == .diff(path: "b.rs", .uncommitted))
    #expect(actions.press(KeyChord(.escape)) == .run(.closeFile))
    #expect(actions.inspector == nil && actions.explorer == nil)

    let next = await openExplorer(in: actions)
    #expect(next.press(KeyChord(.tab)))
    await next.explorer.load()
    #expect(next.press(KeyChord(.return)))
    actions.modals.remove(next.modal)
    #expect(actions.inspector?.file == InspectedFile(path: "src/a.rs", scope: .staged, page: .diff))
}

/// Esc clears a search before it closes the explorer, and ← and → are the field's while there's one. Brought over an open
/// file, the explorer is on that file, not on the last search.
@MainActor
@Test func aSearchTakesTheExplorersKeys() async {
    let actions = handler()
    actions.select(7)
    let model = await openExplorer(in: actions)
    model.explorer.query = "src"
    await model.explorer.searching?.value
    #expect(!model.press(KeyChord(.left)) && !model.press(KeyChord(.right)))
    #expect(model.press(KeyChord(.escape)) && model.explorer.query.isEmpty)
    #expect(!model.press(KeyChord(.escape)), "now the modal's")
    model.explorer.query = "a.rs"
    await model.explorer.searching?.value
    #expect(model.press(KeyChord(.return)))
    #expect(actions.inspector?.file?.path == "src/a.rs")
    actions.explore(.files)
    #expect(model.explorer.query.isEmpty && model.explorer.selected?.target == .file(path: "src/a.rs"))
}

/// Another session closes the explorer and the Inspector opened from it.
@MainActor
@Test func anotherSessionClosesTheExplorer() async {
    let actions = handler()
    actions.select(7)
    let model = await openExplorer(in: actions)
    model.activate(model.explorer.selected!)
    actions.select(8)
    #expect(actions.inspector == nil && actions.explorerShown == nil && actions.explorer == nil)
}

/// Showing another session closes the Inspector; showing the same one keeps it.
@MainActor
@Test func anotherSessionClosesTheInspector() {
    let actions = handler()
    actions.select(7)
    actions.inspect(diagram)
    actions.select(7)
    #expect(actions.inspector != nil)
    actions.select(8)
    #expect(actions.inspector == nil)
}
