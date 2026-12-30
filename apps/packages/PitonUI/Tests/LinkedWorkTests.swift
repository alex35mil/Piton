import Testing

@testable import PitonKit
@testable import PitonUI

private func work(session: Int64?, stage: String?) throws -> SessionContext.LinkedWork {
    var fields: [String: JSON] = ["title": .string("One"), "url": .string("https://one")]
    if let session { fields["session"] = .integer(session) }
    if let stage { fields["stage"] = .string(stage) }
    return try JSON.object(fields).decode(SessionContext.LinkedWork.self)
}

private func state(_ work: SessionContext.LinkedWork, _ sessions: SessionEntry...) -> LinkedWorkState {
    LinkedWorkState(work, listed: { key in sessions.first { $0.key == key } }, labels: .builtIn)
}

/// A linked item says what its session's card says, but for a stopped one: then where its work stands, which Stopped
/// wouldn't tell.
@Test func linkedWorkSaysWhereItStands() throws {
    let running = try liveSession(.working, ["stage": .string("implementing")])
    #expect(state(try work(session: 7, stage: "implementing"), running).word == "Implementing")
    #expect(state(try work(session: 7, stage: "implementing"), running).role == .accent)
    let asking = try liveSession(.needsInput, ["stage": .string("planning")])
    #expect(state(try work(session: 7, stage: "planning"), asking).word == "Needs input")
    // Finished work whose agent runs: its card says Working.
    #expect(state(try work(session: 7, stage: "ready"), try liveSession(.working)).word == "Working")
    for (stage, word) in [
        ("implementing", "Implementing"), ("ready", "Ready"), ("shipped", "Shipped"), ("canceled", "Canceled"),
    ] {
        #expect(state(try work(session: 7, stage: stage), try stoppedSession()).word == word)
    }
    #expect(state(try work(session: 7, stage: nil), try stoppedSession()).word == "Stopped")
    #expect(state(try work(session: nil, stage: nil)).word == nil, "open work nothing is known of")
}

/// A session the list no longer has, or whose worker is being deleted, is no link: the row falls back to the stage and the
/// tracker at once, whatever the daemon last said.
@Test func aSessionThatIsGoneIsNoLink() throws {
    let linked = try work(session: 7, stage: "shipped")
    #expect(state(linked, try liveSession(.idle, ["stage": .string("shipped")])).session?.key == 7)
    #expect(state(linked).session == nil && state(linked).word == "Shipped")
    let deleting = try sessionEntry(["state": .string("deleting")])
    #expect(state(linked, deleting).session == nil && state(linked, deleting).word == "Shipped")
}
