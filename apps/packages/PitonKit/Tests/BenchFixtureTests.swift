import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

/// The lines the bench's fake daemon sends decode as the app reads them: when a protocol change makes one fail, the app
/// shows no sessions and `piton-bench` can't run. That happened once (#746 made `gates` required; the fixture had none),
/// and the bench held the screen, waiting for a session the app never opened.
private func decoded(_ line: JSON) throws -> Incoming {
    try JSONDecoder().decode(Incoming.self, from: JSONEncoder().encode(line))
}

@Test func theBenchSessionListDecodes() throws {
    let line = LongConversation.sessions([
        LongConversation.entry(session: LongConversation.session, title: LongConversation.title, status: .idle),
        LongConversation.entry(
            session: 2, title: "With a draft", status: .working, draft: LongConversation.draft),
    ])
    guard case .sessions(let list) = try decoded(line) else {
        Issue.record("not a sessions line")
        return
    }
    #expect(list.sessions.map(\.key) == [LongConversation.session, 2])
    // The list shows them, so ⌥↑ and ⌥↓ switch between them: a thread shows only under its project's chat, which the
    // fake daemon has none of.
    #expect(list.sessions.allSatisfy { $0.kind == .session })
}

@Test func theBenchSnapshotDecodes() throws {
    let line = LongConversation().snapshot(seq: 0, status: .idle)
    guard case .snapshot = try decoded(line) else {
        Issue.record("not a snapshot line")
        return
    }
}
