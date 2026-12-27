import Foundation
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

private let project = ChatScope.project(source: "/p/app")
private let epic = ChatScope.parent(
    source: "/p/app", item: SessionItem(id: "github:o/r#12", reference: "#12", title: "Epic"))

@MainActor
private func ids(_ session: SessionEntry) -> [String] {
    let actions = handler()
    actions.store.sessions = [session]
    return SessionMenu.entries(for: .session(session.key), actions: actions).map(\.id)
}

@MainActor
private func ids(_ scope: ChatScope, _ session: SessionEntry?) -> [String] {
    let actions = handler()
    actions.store.chats = [ChatEntry(chat: 2, scope: scope, name: "chat", session: session)]
    return SessionMenu.entries(for: .chat(2), actions: actions).map(\.id)
}

/// A session's entries in each state, its worker's last; a thread at the source has no worker's.
@MainActor
@Test func aSessionsMenuFollowsItsState() throws {
    let worker = ["new-session", "delete-worker"]
    #expect(ids(try liveSession(.idle)) == ["rename", "unread", "compact", "restart", "stop"] + worker)
    // pi's compaction would abort a running turn.
    #expect(ids(try liveSession(.working)) == ["rename", "unread", "restart", "stop"] + worker)
    #expect(ids(try stoppedSession()) == ["rename", "unread", "resume", "delete"] + worker)
    #expect(ids(try failed("first")) == ["rename", "unread", "discard", "delete"] + worker)
    #expect(ids(try failed("resume")) == ["rename", "unread", "cancel-resume", "delete"] + worker)
    let creating = try sessionEntry([
        "state": .string("creating"), "run": .string("first"), "step": .string("launch"),
    ])
    #expect(ids(creating) == ["rename", "unread"] + worker)
    #expect(ids(try stoppedSession(atSource)) == ["rename", "unread", "resume", "delete"])
    #expect(!ids(try stoppedSession(["unread": .bool(true)])).contains("unread"), "unread already")
}

/// A chat's entries: its own, and its session's by state, without a rename or a delete. Only the Assistant's and a
/// project's clear their context; one that never ran has only its own.
@MainActor
@Test func aChatsMenuFollowsItsSession() throws {
    let worker = ["new-session", "delete-worker"]
    #expect(
        ids(epic, try liveSession(.idle)) == ["memory", "floating", "unread", "compact", "restart", "stop"] + worker)
    #expect(ids(epic, try liveSession(.working)) == ["memory", "floating", "unread", "restart", "stop"] + worker)
    #expect(ids(epic, try stoppedSession()) == ["memory", "floating", "unread", "resume"] + worker)
    #expect(ids(epic, try failed("first")) == ["memory", "floating", "unread", "discard"] + worker)
    #expect(ids(epic, try failed("resume")) == ["memory", "floating", "unread", "cancel-resume"] + worker)
    #expect(ids(project, try stoppedSession(atSource)) == ["memory", "floating", "unread", "clear", "resume"])
    #expect(ids(.app, try stoppedSession(atSource)) == ["memory", "floating", "unread", "clear", "resume"])
    #expect(ids(epic, nil) == ["memory", "floating"])
}

/// While its worker is being deleted nothing is done to a session, and a chat keeps only its own entries; after a
/// deletion that failed, the worker is kept or deleted again.
@MainActor
@Test func aWorkersDeletionLimitsItsSessionsMenu() throws {
    let deleting = try sessionEntry(["state": .string("deleting")])
    #expect(ids(deleting).isEmpty)
    #expect(ids(epic, deleting) == ["memory", "floating"])
    let failed = try sessionEntry(["state": .string("delete_failed"), "message": .string("no")])
    let worker = ["keep-worker", "new-session", "delete-worker"]
    #expect(ids(failed) == ["rename", "unread"] + worker)
    #expect(ids(epic, failed) == ["memory", "floating", "unread"] + worker)
}

/// A menu made for an Epic while it was unread offers Mark as Unread once it's read: the heading holds only what its
/// menu is for, and the entries are the store's now.
@MainActor
@Test func anEpicsMenuOffersMarkAsUnreadOnceItsRead() throws {
    let actions = handler()
    let chat = { (session: SessionEntry) in ChatEntry(chat: 3, scope: epic, name: "Epic", session: session) }
    actions.store.chats = [chat(try stoppedSession(["unread": .bool(true)]))]
    let heading = HeadingContent(project: "app", title: "Epic", target: .chat(3))
    let offers = { SessionMenu.entries(for: heading.target, actions: actions).contains { $0.id == "unread" } }
    #expect(!offers())
    actions.store.chats = [chat(try stoppedSession())]
    #expect(offers())
}

/// A chat on screen or already floating has no Open Floating.
@MainActor
@Test func aShownChatHasNoOpenFloating() {
    let actions = handler()
    actions.store.chats = [ChatEntry(chat: 2, scope: project, name: "app")]
    let offers = { SessionMenu.entries(for: .chat(2), actions: actions).contains { $0.id == "floating" } }
    #expect(offers())
    actions.floating = 2
    #expect(!offers())
    actions.floating = nil
    actions.selected = .chat(2)
    #expect(!offers())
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
        actions.floating = 3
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
            ["files", "changes"], ["rename", "unread"], ["compact", "restart", "stop"], worker,
        ])
    let page = SessionActionPicker.page(handler: actions, target: .session(session.key))
    #expect(page.sections.map(\.title) == [nil, "Worker fix"])
    #expect(page.sections.map(\.items.count) == [7, 2])

    actions.store.chats = [ChatEntry(chat: 2, scope: project, name: "app", session: session)]
    actions.selected = .chat(2)
    #expect(
        groups(.chat(2)) == [
            ["files", "changes"], ["memory", "unread"], ["clear", "compact", "restart", "stop"], worker,
        ])
}

/// The worker's entries: New Session Here opens the flow with the floating chat out of its way, and Delete Worker the
/// worker's deletion.
@MainActor
@Test func aChatsWorkerEntriesRun() throws {
    let actions = handler()
    actions.store.chats = [ChatEntry(chat: 3, scope: epic, name: "Epic", session: try stoppedSession())]
    actions.floating = 3
    let entries = SessionMenu.entries(for: .chat(3), actions: actions)
    #expect(MenuSection.sections(entries).map(\.title) == [nil, nil, "Worker fix"])
    try #require(entries.first { $0.id == "new-session" }).run()
    #expect(actions.picking?.project == "/p/app")
    #expect(actions.floating == nil)
    try #require(entries.first { $0.id == "delete-worker" }).run()
    #expect(actions.dialog != nil)
}
