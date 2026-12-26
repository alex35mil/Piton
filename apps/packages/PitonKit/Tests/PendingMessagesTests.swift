import Foundation
import Testing

@testable import PitonKit

// A sent message stays pending until its session's view shows it (`LandingMessage.landed`).

private let session: SessionKey = 7
private let view: ViewID = 1

private func message(_ id: String) -> Store.Outgoing {
    Store.Outgoing(id: id, session: session, text: id, mode: .prompt, draft: nil, images: [])
}

private func user(_ id: ItemID, sentAs: String?) throws -> Item {
    var fields: [String: JSON] = [
        "type": .string("user"), "id": .integer(Int64(id)), "timestamp": .null, "content": .string("hi"),
    ]
    if let sentAs { fields["message_id"] = .string(sentAs) }
    return try JSON.object(fields).decode(Item.self)
}

/// A view state with `arriving` and the queue's messages, each `(id, message_ids)`.
private func state(arriving: [String] = [], queued: [(QueuedMessageID, [String])] = []) throws -> ViewState {
    let messages: [JSON] = queued.map { id, sentAs in
        var fields: [String: JSON] = [
            "id": .integer(Int64(id)), "lane": .string("follow_up"), "text": .string("q"), "images": .array([]),
            "state": .string("waiting"), "sendable": .bool(false),
        ]
        if !sentAs.isEmpty { fields["message_ids"] = .array(sentAs.map(JSON.string)) }
        return .object(fields)
    }
    var fields: [String: JSON] = [
        "status": .string("working"), "workspace": .string("/w"), "runtime": .string("host"),
        "queue": .object(["messages": .array(messages)]), "dialogs": .array([]), "questions": .array([]),
    ]
    if !arriving.isEmpty { fields["arriving"] = .array(arriving.map(JSON.string)) }
    return try JSON.object(fields).decode(ViewState.self)
}

private func model(
    view: ViewID = view, seq: UInt64, items: [Item] = [], state: ViewState?
) -> SessionModel {
    var model = SessionModel(session: session)
    try! model.apply(
        Snapshot(session: session, view: view, seq: seq, items: items, hasMore: false, firstID: 1, state: state))
    return model
}

@Test func aMessageWaitsUntilItsItemShows() throws {
    let landing = LandingMessage(message: message("m1"), at: ResumePoint(view: view, seq: 5))
    // Before the point: whatever it says, the reply came first.
    #expect(!landing.landed(in: model(seq: 4, state: try state())))
    // At the point and arriving: still on its way.
    #expect(!landing.landed(in: model(seq: 5, state: try state(arriving: ["m1"]))))
    // Its user item, tagged with its id.
    #expect(landing.landed(in: model(seq: 6, items: [try user(1, sentAs: "m1")], state: try state())))
    #expect(
        !landing.landed(in: model(seq: 6, items: [try user(1, sentAs: "other")], state: try state(arriving: ["m1"]))))
}

@Test func aMessageQueuedWhileTheAgentWorksLandsAsItsQueueEntry() throws {
    let landing = LandingMessage(message: message("m1"), at: ResumePoint(view: view, seq: 5))
    #expect(landing.landed(in: model(seq: 3, state: try state(queued: [(1, ["m1"])]))), "tagged, even before the point")
    #expect(!landing.landed(in: model(seq: 6, state: try state(arriving: ["m1"], queued: [(1, [])]))))
}

@Test func everySendOfAMergedSteerLandsAsItsEntry() throws {
    let merged = model(seq: 3, state: try state(queued: [(1, ["m1", "m2"])]))
    for id in ["m1", "m2"] {
        #expect(LandingMessage(message: message(id), at: ResumePoint(view: view, seq: 5)).landed(in: merged))
    }
    #expect(!merged.shows(sent: "m3"))
}

@Test func aMessageThatNeverShowsLeavesAtItsPoint() throws {
    // pi took it as a command: at the point, it isn't arriving and nothing is tagged.
    let landing = LandingMessage(message: message("m1"), at: ResumePoint(view: view, seq: 5))
    #expect(landing.landed(in: model(seq: 5, state: try state())))
    // pi started again: another view never shows it.
    #expect(landing.landed(in: model(view: 2, seq: 0, state: try state())))
}

@Test func landingMessagesSettleBySession() throws {
    var landing = LandingMessages()
    landing.took(message("a"), session: session, at: ResumePoint(view: view, seq: 5))
    landing.took(message("b"), session: session, at: ResumePoint(view: view, seq: 6))
    #expect(landing.messages(for: session).map(\.id) == ["a", "b"])
    #expect(landing.settle(with: model(seq: 6, items: [try user(1, sentAs: "a")], state: try state(arriving: ["b"]))))
    #expect(landing.messages(for: session).map(\.id) == ["b"])
    #expect(!landing.settle(with: model(seq: 6, state: try state(arriving: ["b"]))), "nothing went")
    landing.forget(session)
    #expect(landing.messages(for: session).isEmpty)
}

/// The view can show a message before the daemon's reply to its send: it isn't pending any more, whatever stage the
/// store has it at.
@Test func aShownMessageIsntPendingBeforeItsReply() throws {
    #expect(model(seq: 3, items: [try user(1, sentAs: "m1")], state: try state()).shows(sent: "m1"))
    #expect(model(seq: 3, state: try state(queued: [(1, ["m1"])])).shows(sent: "m1"))
    #expect(!model(seq: 3, items: [try user(1, sentAs: nil)], state: try state(arriving: ["m1"])).shows(sent: "m1"))
}

@Test func sendRepliesCarryTheirPoint() throws {
    let chat = try JSON.object(["session": .integer(9)]).decode(ChatSent.self)
    #expect(chat == .session(9, at: nil), "a session's first prompt: no point")
    let item = try user(1, sentAs: "m1")
    guard case .user(let decoded) = item else {
        Issue.record("not a user item")
        return
    }
    #expect(decoded.messageID == "m1")
    #expect(try state(arriving: ["x"]).arriving == ["x"])
    #expect(try state().arriving.isEmpty, "left out when nothing is on its way")
}
