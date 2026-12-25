import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

@MainActor
private func handler() -> ActionHandler {
    ActionHandler(
        store: Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
            unsent: .memory))
}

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
    #expect(actions.path == KeymapContext.inspector.path, "the box's context gives way")
    #expect(actions.press(KeyChord(.escape)) == .run(.closeInspector))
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
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleInspectorView))
    #expect(actions.inspector?.subject == .diagram(MarkdownDiagram(source: "graph TD\n A --> B"), .source))
    #expect(actions.press(KeyChord(.tab)) == .run(.toggleInspectorView))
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

/// A stopped session in a worker, as the host lists it.
private func stoppedSession() throws -> SessionEntry { try sessionEntry(["state": .string("stopped")]) }

private func liveSession(_ status: SessionStatus) throws -> SessionEntry {
    try sessionEntry([
        "state": .string("live"), "status": .string(status.rawValue), "active_at": .integer(7), "clients": .integer(0),
    ])
}

private func sessionEntry(_ state: [String: JSON]) throws -> SessionEntry {
    let session: [String: JSON] = [
        "key": .integer(7), "kind": .string("session"), "project": .string("/p/app"), "runtime": .string("sandbox"),
        "reviewer": .object(["kind": .string("follow")]),
        "gates": .object(["plan": .bool(false), "submit": .bool(true), "ship": .bool(true)]),
        "created_at": .integer(7), "updated_at": .integer(7),
        "title": .string("Fix login"),
        "workspace": .string("/p/app.workers/fix"),
        "checkout": .object(["kind": .string("worker"), "name": .string("fix")]),
    ]
    return try JSON.object(session.merging(state) { $1 }).decode(SessionEntry.self)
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

/// A parent's chat whose session runs in a worker offers Delete Worker, which opens the worker's deletion; a project's
/// chat at the source and a chat that never ran don't.
@MainActor
@Test func aParentsChatOffersDeleteWorker() throws {
    let actions = handler()
    let item = SessionItem(id: "github:o/r#12", reference: "#12", title: "Epic")
    let epic = ChatEntry(
        chat: 3, scope: .parent(source: "/p/app", item: item), name: "Epic", parentKind: .epic,
        session: try stoppedSession())
    let project = ChatEntry(chat: 2, scope: .project(source: "/p/app"), name: "app's agent")
    let unused = ChatEntry(chat: 4, scope: .parent(source: "/p/app", item: item), name: "Epic", parentKind: .epic)
    let ids = { (chat: ChatEntry) in ChatMenu.entries(store: actions.store, chat: chat, actions: actions).map(\.id) }
    #expect(ids(epic).contains("delete-worker"))
    #expect(!ids(project).contains("delete-worker"))
    #expect(!ids(unused).contains("delete-worker"))
    let entry = try #require(
        ChatMenu.entries(store: actions.store, chat: epic, actions: actions).first { $0.id == "delete-worker" })
    entry.run()
    #expect(actions.dialog != nil, "it opens the worker's deletion")
}

/// While its worker is being deleted, a chat offers nothing that acts on its session; after a failure, keeping the worker
/// or deleting it again.
@MainActor
@Test func aChatInDeletionOffersNothingToDoToIt() throws {
    let actions = handler()
    let item = SessionItem(id: "github:o/r#12", reference: "#12", title: "Epic")
    let ids = { (state: [String: JSON]) in
        let chat = ChatEntry(
            chat: 3, scope: .parent(source: "/p/app", item: item), name: "Epic", parentKind: .epic,
            session: try sessionEntry(state))
        return ChatMenu.entries(store: actions.store, chat: chat, actions: actions).map(\.id)
    }
    #expect(try ids(["state": .string("deleting")]) == ["memory", "floating"])
    let failed = try ids(["state": .string("delete_failed"), "message": .string("no")])
    #expect(failed.contains("keep-worker") && failed.contains("delete-worker"))
    #expect(!(try ids(["state": .string("stopped")])).contains("keep-worker"))
}

/// Stop Session's key asks only about the active session: with none, no dialog opens.
@MainActor
@Test func stopSessionNeedsAnActiveSession() {
    let actions = handler()
    #expect(!actions.canRun(.stopSession))
    actions.perform(.stopSession, on: actions.path)
    #expect(actions.dialog == nil)
}

/// A live chat offers Restart, and Compact Context only while it's idle: pi's compaction would abort its turn. A stopped
/// one offers neither.
@MainActor
@Test func aLiveChatOffersRestartAndCompactsWhenIdle() throws {
    let actions = handler()
    let ids = { (session: SessionEntry) in
        let chat = ChatEntry(chat: 2, scope: .project(source: "/p/app"), name: "app", session: session)
        return Set(ChatMenu.entries(store: actions.store, chat: chat, actions: actions).map(\.id))
    }
    #expect(ids(try liveSession(.idle)).isSuperset(of: ["restart", "compact"]))
    #expect(ids(try liveSession(.working)).contains("restart"))
    #expect(!ids(try liveSession(.working)).contains("compact"))
    #expect(ids(try stoppedSession()).isDisjoint(with: ["restart", "compact"]))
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

/// Mark as Unread acts on what's in front: the floating chat over the selection, and nothing when that chat never ran,
/// rather than the session hidden behind it.
@MainActor
@Test func markAsUnreadActsOnWhatIsInFront() throws {
    let actions = handler()
    let session = try stoppedSession()
    let ran = ChatEntry(chat: 2, scope: .project(source: "/p/app"), name: "app", session: session)
    actions.store.chats = [ran, ChatEntry(chat: 3, scope: .project(source: "/p/site"), name: "site")]
    actions.selected = .chat(2)
    #expect(actions.sessionInFront?.key == session.key)
    actions.floating = 3
    #expect(actions.sessionInFront == nil)
    actions.selected = nil
    actions.floating = 2
    #expect(actions.sessionInFront?.key == session.key)
    actions.markUnread(session.key)
    #expect(actions.floating == nil, "it closes")
}

/// A chat that ran and is read offers Mark as Unread; one that never ran doesn't.
@MainActor
@Test func aChatOffersMarkAsUnread() throws {
    let actions = handler()
    let ids = { (chat: ChatEntry) in ChatMenu.entries(store: actions.store, chat: chat, actions: actions).map(\.id) }
    let project = ChatScope.project(source: "/p/app")
    #expect(ids(ChatEntry(chat: 2, scope: project, name: "app", session: try stoppedSession())).contains("unread"))
    #expect(!ids(ChatEntry(chat: 2, scope: project, name: "app")).contains("unread"))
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
