import Foundation
import Testing

@testable import PitonKit

private struct Fixture: Decodable {
    let results: SearchResults
    let matches: [FindMatch]
}

/// The daemon's own fixture: a result for each place a session is found in.
@Test func searchResultsDecode() throws {
    let url = try #require(Bundle.module.url(forResource: "search.json", withExtension: nil, subdirectory: "Fixtures"))
    let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: url))
    let found = fixture.results
    #expect(
        found.results.map(\.place) == [.session, .chat(3), .archived, .file("/s/old.jsonl", resumable: true)])
    #expect(found.results[0].message == MessageRef(role: .user, at: 1_700_000_000_000))
    #expect(found.results[0].title == "Test builds")
    #expect(found.results[1].project == nil)
    #expect(found.words == ["firewall", "sign"])
    #expect(found.more && !found.reading)
    #expect(fixture.matches == [FindMatch(item: 4, count: 2)])
}

@Test func searchRequestsAreTheDaemons() {
    #expect(
        Request.sessionsSearch(query: "firewall signing").json(id: "1")
            == .object([
                "id": .string("1"), "type": .string("sessions.search"), "query": .string("firewall signing"),
            ]))
    #expect(
        Request.conversationFind(4, .phrase("sign")).json(id: "3")
            == .object([
                "id": .string("3"), "type": .string("conversation.find"), "session": .integer(4),
                "text": .string("sign"),
            ]))
    #expect(
        Request.conversationFind(4, .words(["sign", "fire"])).json(id: "3")
            == .object([
                "id": .string("3"), "type": .string("conversation.find"), "session": .integer(4),
                "words": .array([.string("sign"), .string("fire")]),
            ]))
    #expect(
        Request.conversationLocate(4, MessageRef(role: .agent, at: 17)).json(id: "2")
            == .object([
                "id": .string("2"), "type": .string("conversation.locate"), "session": .integer(4),
                "role": .string("agent"), "at": .integer(17),
            ]))
}
