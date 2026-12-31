import PitonBenchFixture
import Testing

@testable import PitonKit

private func result(_ session: SessionKey, at: Int64) -> SearchResult {
    SearchResult(
        session: session, place: .session, title: "Session \(session)", project: .at("/p/app"),
        message: MessageRef(role: .user, at: at), text: "text")
}

/// The session with the newest result comes first, and each keeps its own newest first.
@Test func resultsAreGroupedBySession() {
    let found = SearchResults(
        results: [result(7, at: 9), result(4, at: 8), result(7, at: 5), result(2, at: 4), result(4, at: 1)],
        words: ["text"], more: false, reading: false)
    #expect(found.groups.map(\.session) == [7, 4, 2])
    #expect(found.groups.map { $0.results.map(\.message.at) } == [[9, 5], [8, 1], [4]])
    #expect(found.groups[0].title == "Session 7")
    #expect(SearchResults(results: [], words: [], more: false, reading: false).groups.isEmpty)
}
