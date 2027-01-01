import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

/// Session list entries as the host lists them.
enum ListedSessions {
    static let live: @Sendable (String) -> [String: JSON] = { status in
        [
            "state": .string("live"), "status": .string(status), "active_at": .integer(7), "clients": .integer(0),
        ]
    }
    static let stopped: [String: JSON] = ["state": .string("stopped")]

    /// A session in a worker of `/p/app`, idle, with `fields` over the usual ones.
    static func session(_ key: Int64, _ fields: [String: JSON] = [:]) throws -> SessionEntry {
        let usual: [String: JSON] = [
            "key": .integer(key), "kind": .string("session"), "project": ProjectRef.at("/p/app").json,
            "runtime": .string("sandbox"), "reviewers": .array([.object(["kind": .string("follow")])]),
            "gates": .object(["plan": .bool(false), "submit": .bool(true), "ship": .bool(true)]),
            "created_at": .integer(key), "updated_at": .integer(key), "title": .string("Session \(key)"),
            "workspace": .string("/p/app.workers/w\(key)"),
            "checkout": .object(["kind": .string("worker"), "name": .string("w\(key)")]),
        ].merging(live("idle")) { $1 }
        return try JSON.object(usual.merging(fields) { $1 }).decode(SessionEntry.self)
    }

    /// A thread, at the project's source.
    static func thread(_ key: Int64, _ fields: [String: JSON] = [:]) throws -> SessionEntry {
        try session(
            key,
            ["kind": .string("thread"), "checkout": .object(["kind": .string("source")])].merging(fields) { $1 })
    }

    static func draft(_ key: String, _ text: String, project: String = "/p/app", at: UInt64 = 1) throws -> Draft {
        try JSON.object([
            "key": .string(key), "text": .array([.object(["kind": .string("text"), "text": .string(text)])]),
            "updated_at": .integer(Int64(at)), "project": ProjectRef.at(project).json,
            "target": .object([
                "kind": .string("new_session"), "project": .string(project),
                "checkout": .object(["kind": .string("new_worker")]), "runtime": .string("sandbox"),
                "gates": .object(["plan": .bool(false), "submit": .bool(true), "ship": .bool(true)]),
            ]),
        ]).decode(Draft.self)
    }

    static let flag: @Sendable (String) -> [String: JSON] = { ["flag": .object(["key": .string($0)])] }

    static let projectChat = ChatEntry(chat: 2, scope: .project(.at("/p/app")), name: "app's agent")

    /// An Epic of `/p/app` with a chat, over `children`.
    static func epic(_ children: [SessionGroup.Child]) -> SessionGroup {
        SessionGroup(
            parent: .init(id: "github:me/app#10", reference: "#10", title: "Rollout", kind: .epic), chat: 3,
            createdAt: 50, children: children)
    }

    static func epicChat(_ session: SessionEntry? = nil) -> ChatEntry {
        ChatEntry(
            chat: 3,
            scope: .parent(
                .at("/p/app"), item: SessionItem(id: "github:me/app#10", reference: "#10", title: "Rollout")),
            name: "Rollout", parentKind: .epic, session: session)
    }
}

/// The list shows each project's chat with its threads, its drafts, then its groups and other sessions: the stopped ones
/// behind a fold, but the flagged ones, and a stopped thread only while it's unread or flagged. The keys go through what
/// it shows, in its order.
@Test func theSessionListShowsAProjectsRowsInOrder() throws {
    let groups = Store.group(
        [
            try ListedSessions.thread(20), try ListedSessions.thread(21, ListedSessions.stopped),
            try ListedSessions.thread(
                22, ListedSessions.stopped.merging(["unread": .bool(true)]) { $1 }),
            try ListedSessions.session(60), try ListedSessions.session(40),
            try ListedSessions.session(41, ListedSessions.stopped),
            try ListedSessions.session(
                39, ListedSessions.stopped.merging(ListedSessions.flag("on_hold")) { $1 }),
            try ListedSessions.session(30, ListedSessions.stopped.merging(["unread": .bool(true)]) { $1 }),
        ],
        drafts: [try ListedSessions.draft("d", "Try it")],
        groups: [ListedSessions.epic([.session(40), .session(41)])],
        chats: [ListedSessions.projectChat, ListedSessions.epicChat()])
    let folded = SessionListContent(groups, unfolded: [], shipped: .whole)
    #expect(
        folded.order == [
            .chat(2), .session(22), .session(20), .draft("d"), .session(60), .chat(3), .session(40), .session(39),
        ])
    #expect(folded.projects[0].fold == .init(count: 2, unread: 1, unfolded: false))
    let unfolded = SessionListContent(groups, unfolded: [ProjectRef.at("/p/app").id], shipped: .whole)
    #expect(
        unfolded.order == [
            .chat(2), .session(22), .session(20), .draft("d"), .session(60), .chat(3), .session(40), .session(41),
            .session(39), .session(30),
        ])
    #expect(unfolded.projects[0].fold?.unfolded == true)
    // What the list scrolls to.
    #expect(folded.id(of: .chat(3)) == "group:github:me/app#10")
    #expect(folded.id(of: .chat(2)) == "chat:2")
    #expect(folded.id(of: .session(40)) == "session:40")
    #expect(folded.id(of: .draft("d")) == "d")
    #expect(folded.id(of: .chat(9)) == nil)
}
