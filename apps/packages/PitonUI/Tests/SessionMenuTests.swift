import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit
@testable import PitonUI

private let atSource: [String: JSON] = [
    "kind": .string("thread"), "workspace": .string("/p/app"), "checkout": .object(["kind": .string("source")]),
]

private func failed(_ run: String) throws -> SessionEntry {
    try sessionEntry([
        "state": .string("failed"), "run": .string(run), "step": .string("launch"),
        "error": .object(["kind": .string("launch")]), "message": .string("pi didn't start"),
    ])
}

private let project = ChatSubject.project(.at("/p/app"))
private let epic = ChatSubject.parent(
    .at("/p/app"), item: SessionItem(id: "github:o/r#12", reference: "#12", title: "Epic"))

@MainActor
private func ids(_ session: SessionEntry) -> [String] {
    let actions = handler()
    actions.store.sessions = [session]
    return SessionMenu.entries(for: .session(session.key), actions: actions).map(\.id)
}

@MainActor
private func ids(_ subject: ChatSubject, _ session: SessionEntry?) -> [String] {
    let actions = handler()
    actions.store.chats = [ChatEntry(chat: 2, subject: subject, name: "chat", session: session)]
    return SessionMenu.entries(for: .chat(2), actions: actions).map(\.id)
}

/// A session's entries in each state, its worker's last; a thread at the source has no worker's.
@MainActor
@Test func aSessionsMenuFollowsItsState() throws {
    let worker = ["new-session", "delete-worker"]
    #expect(
        ids(try liveSession(.idle)) == ["rename", "floating", "unread", "flag", "compact", "restart", "stop"] + worker)
    // pi's compaction would abort a running turn.
    #expect(ids(try liveSession(.working)) == ["rename", "floating", "unread", "flag", "restart", "stop"] + worker)
    #expect(ids(try stoppedSession()) == ["rename", "floating", "unread", "flag", "resume", "delete"] + worker)
    #expect(ids(try failed("first")) == ["rename", "floating", "unread", "flag", "discard", "delete"] + worker)
    #expect(ids(try failed("resume")) == ["rename", "floating", "unread", "flag", "cancel-resume", "delete"] + worker)
    let creating = try sessionEntry([
        "state": .string("creating"), "run": .string("first"), "step": .string("launch"),
    ])
    #expect(ids(creating) == ["rename", "floating", "unread", "flag"] + worker)
    #expect(ids(try stoppedSession(atSource)) == ["rename", "floating", "unread", "flag", "resume", "delete"])
    #expect(!ids(try stoppedSession(["unread": .bool(true)])).contains("unread"), "unread already")
}

/// A chat's entries: its own, and its session's by state, without a rename or a delete. Only the Assistant's and a
/// project's clear their context; one that never ran has only its own.
@MainActor
@Test func aChatsMenuFollowsItsSession() throws {
    let worker = ["new-session", "delete-worker"]
    #expect(
        ids(epic, try liveSession(.idle)) == ["memory", "floating", "unread", "flag", "compact", "restart", "stop"]
            + worker)
    #expect(
        ids(epic, try liveSession(.working)) == ["memory", "floating", "unread", "flag", "restart", "stop"] + worker)
    #expect(ids(epic, try stoppedSession()) == ["memory", "floating", "unread", "flag", "resume"] + worker)
    #expect(ids(epic, try failed("first")) == ["memory", "floating", "unread", "flag", "discard"] + worker)
    #expect(ids(epic, try failed("resume")) == ["memory", "floating", "unread", "flag", "cancel-resume"] + worker)
    #expect(ids(project, try stoppedSession(atSource)) == ["memory", "floating", "unread", "flag", "clear", "resume"])
    #expect(ids(.app, try stoppedSession(atSource)) == ["memory", "floating", "unread", "flag", "clear", "resume"])
    #expect(ids(epic, nil) == ["memory", "floating"])
}

/// While its worker is being deleted nothing is done to a session, and a chat keeps only its own entries; after a
/// deletion that failed, the worker is kept or deleted again; after one that left files, they're only tried again.
@MainActor
@Test func aWorkersDeletionLimitsItsSessionsMenu() throws {
    let deleting = try sessionEntry(["state": .string("deleting")])
    #expect(ids(deleting).isEmpty)
    #expect(ids(epic, deleting) == ["memory", "floating"])
    let failed = try sessionEntry(["state": .string("delete_failed"), "message": .string("no")])
    let worker = ["keep-worker", "new-session", "delete-worker"]
    #expect(ids(failed) == ["rename", "floating", "unread", "flag"] + worker)
    #expect(ids(epic, failed) == ["memory", "floating", "unread", "flag"] + worker)
    let left = try sessionEntry(["state": .string("clear_failed"), "message": .string("no")])
    #expect(ids(left) == ["clear-worker"])
    #expect(ids(epic, left) == ["memory", "floating", "clear-worker"])
    #expect(StatusLabels.builtIn.word(left.state) == "Files not removed")
}

/// A watched session's project apps are in its menu, and so in ⌘K: what can be done to each now, before the worker's.
@MainActor
@Test func aProjectAppIsActedOnFromTheMenu() throws {
    let actions = handler()
    let session = try liveSession(.idle)
    actions.store.sessions = [session]
    let run = { (name: String, state: String) in
        JSON.object([
            "name": .string(name), "state": .object(["kind": .string(state)]), "since": .integer(1),
            "host": .bool(false), "address": .string("http://localhost:5173"), "opens": .bool(true),
        ])
    }
    actions.store.contexts[session.key] = try JSON.object([
        "project_apps": .array([run("web", "ready"), run("api", "seeding"), run("old", "stopped")]),
        "environment": .object([
            "runtime": .object(["kind": .string("host")]), "clients": .array([]),
            "fnox": .object(["state": .string("off")]), "mcp": .array([]),
        ]),
    ]).decode(SessionContext.self)
    let entries = SessionMenu.entries(for: .session(session.key), actions: actions)
    let runs = entries.filter { $0.id.hasPrefix("project-app-") }
    #expect(runs.map(\.title) == ["Reset web to Seed", "Stop web", "Stop api"], "this app is on another device")
    #expect(entries.suffix(2).map(\.id) == ["new-session", "delete-worker"])
}

/// A flagged session's entry edits or clears its flag, in one panel.
@MainActor
@Test func aFlagIsEditedOrCleared() throws {
    let flag: [String: JSON] = [
        "flag": .object(["key": .string("on_hold")])
    ]
    let actions = handler()
    actions.store.sessions = [try stoppedSession(flag)]
    let entry = try #require(
        SessionMenu.entries(for: .session(7), actions: actions).first { $0.id == "flag" })
    #expect(entry.title == "Edit or Clear Flag…")
    entry.run()
    #expect(actions.flagging?.current?.key == "on_hold")
}

/// A stopped session folds away with its project's others, unless it's flagged: the user means to come back to it. A
/// stopped thread stays under its project's chat the same way.
@MainActor
@Test func aFlaggedSessionDoesntFoldAway() throws {
    let flag = JSON.object(["key": .string("on_hold")])
    let actions = handler()
    actions.store.sessions = [
        try stoppedSession(["key": .integer(1)]), try stoppedSession(["key": .integer(2), "flag": flag]),
    ]
    #expect(actions.sessionList.order == [.session(2)])
    #expect(actions.sessionList.projects.first?.fold?.count == 1)
    actions.toggleStopped(in: try #require(actions.store.projects.first).id)
    #expect(actions.sessionList.order == [.session(2), .session(1)])
    #expect(try !stoppedSession(atSource).showsUnderChat)
    #expect(try stoppedSession(atSource.merging(["flag": flag]) { $1 }).showsUnderChat)
}

/// A menu made for an Epic while it was unread offers Mark as Unread once it's read: the heading holds only what its
/// menu is for, and the entries are the store's now.
@MainActor
@Test func anEpicsMenuOffersMarkAsUnreadOnceItsRead() throws {
    let actions = handler()
    let chat = { (session: SessionEntry) in ChatEntry(chat: 3, subject: epic, name: "Epic", session: session) }
    actions.store.chats = [chat(try stoppedSession(["unread": .bool(true)]))]
    let heading = HeadingContent(project: "app", title: "Epic", target: .chat(3))
    let offers = { SessionMenu.entries(for: heading.target, actions: actions).contains { $0.id == "unread" } }
    #expect(!offers())
    actions.store.chats = [chat(try stoppedSession())]
    #expect(offers())
}

/// A session or chat on screen, in the window or in the floating panel, has no Open Floating.
@MainActor
@Test func whatIsOnScreenHasNoOpenFloating() throws {
    let actions = handler()
    let session = try stoppedSession()
    actions.store.sessions = [session]
    actions.store.chats = [ChatEntry(chat: 2, subject: project, name: "app")]
    let screens: [(SessionMenuTarget, SessionScreen)] = [
        (.chat(2), .chat(2)), (.session(session.key), .session(session.key)),
    ]
    for (target, screen) in screens {
        let entry = { SessionMenu.entries(for: target, actions: actions).first { $0.id == "floating" } }
        actions.selected = nil
        try #require(entry()).run()
        #expect(actions.floating == screen)
        #expect(entry() == nil, "in the panel")
        actions.closeFloating()
        actions.selected = screen
        #expect(entry() == nil, "in the window")
    }
}

/// Context opens the side panel of the live session on screen, on touch only: the Mac's is always shown.
@MainActor
@Test func contextIsTheShownSessionsOnTouch() throws {
    for device in ClientDevice.allCases {
        let actions = handler(device: device)
        let session = try liveSession(.idle)
        actions.store.sessions = [session]
        let offers = {
            SessionMenu.entries(for: .session(session.key), actions: actions).contains { $0.id == "context" }
        }
        #expect(!offers(), "not on screen")
        actions.select(session.key)
        #expect(offers() == (device != .mac))
    }
}

/// Files and Changes open the explorer of the live session on screen, on every device, in its mode.
@MainActor
@Test func filesAndChangesAreTheShownSessions() throws {
    for device in ClientDevice.allCases {
        let actions = handler(device: device)
        let session = try liveSession(.working)
        actions.store.sessions = [session]
        let entries = {
            SessionMenu.entries(for: .session(session.key), actions: actions).filter {
                ["files", "changes"].contains($0.id)
            }
        }
        #expect(entries().isEmpty, "not on screen")
        actions.select(session.key)
        #expect(entries().map(\.title) == ["Files", "Changes"])
        entries().last?.run()
        #expect(actions.explorerShown?.explorer.mode == .changes)
        actions.closeExplorer()
        actions.float(.chat(3))
        #expect(entries().isEmpty, "a chat floats over it")
    }
    let stopped = handler()
    let session = try stoppedSession()
    stopped.store.sessions = [session]
    stopped.select(session.key)
    #expect(!SessionMenu.entries(for: .session(session.key), actions: stopped).contains { $0.id == "files" })
}

/// Without a keyboard, Find is in the menu of the conversation on screen, a stopped session's too; the Mac has \u{2318}F.
@MainActor
@Test func findIsInTheMenuOnTouch() throws {
    let find = { (device: ClientDevice, selected: Bool) in
        let actions = handler(device: device)
        actions.store.sessions = [try stoppedSession()]
        if selected { actions.select(7) }
        return SessionMenu.entries(for: .session(7), actions: actions).contains { $0.id == "find" }
    }
    #expect(try find(.iphone, true) && find(.ipad, true))
    #expect(try !find(.iphone, false), "not on screen")
    #expect(try !find(.mac, true))
}

/// Related entries are a section each: what to look at, the session or chat itself, its run, and its worker. The session
/// action picker, which tells sections apart by title, lists the untitled ones as one.
@MainActor
@Test func relatedEntriesAreASection() throws {
    let actions = handler()
    let session = try liveSession(.idle)
    let groups = { (target: SessionMenuTarget) in
        MenuSection.sections(SessionMenu.entries(for: target, actions: actions)).map { $0.entries.map(\.id) }
    }
    actions.store.sessions = [session]
    actions.select(session.key)
    let worker = ["new-session", "delete-worker"]
    #expect(
        groups(.session(session.key)) == [
            ["files", "changes"], ["rename", "unread", "flag"], ["compact", "restart", "stop"], worker,
        ])
    let page = SessionActionPicker.page(handler: actions, target: .session(session.key))
    #expect(page.sections.map(\.title) == [nil, "Worker fix"])
    #expect(page.sections.map(\.items.count) == [8, 2])

    actions.store.chats = [ChatEntry(chat: 2, subject: project, name: "app", session: session)]
    actions.selected = .chat(2)
    #expect(
        groups(.chat(2)) == [
            ["files", "changes"], ["memory", "unread", "flag"], ["clear", "compact", "restart", "stop"], worker,
        ])
}

/// The worker's entries: New Session Here opens the flow with the floating panel out of its way, and Delete Worker the
/// worker's deletion.
@MainActor
@Test func aChatsWorkerEntriesRun() throws {
    let actions = handler()
    actions.store.chats = [ChatEntry(chat: 3, subject: epic, name: "Epic", session: try stoppedSession())]
    actions.float(.chat(3))
    let entries = SessionMenu.entries(for: .chat(3), actions: actions)
    #expect(MenuSection.sections(entries).map(\.title) == [nil, nil, "Worker fix"])
    try #require(entries.first { $0.id == "new-session" }).run()
    #expect(actions.picking?.project == "/p/app")
    #expect(actions.floating == nil)
    try #require(entries.first { $0.id == "delete-worker" }).run()
    #expect(actions.dialog != nil)
}
