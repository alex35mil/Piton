/// A search's results in one session, as the search view lists them.
public struct SearchGroup: Sendable, Hashable, Identifiable {
    /// Newest first, at least one.
    public let results: [SearchResult]

    /// What the list names it by: every result of a session says the same.
    public var session: SessionKey { results[0].session }
    public var title: String { results[0].title ?? "Untitled" }
    public var project: ProjectRef? { results[0].project }
    public var id: SessionKey { session }
}

extension SearchResults {
    /// The results by session: the session with the newest one first, each session's newest first.
    public var groups: [SearchGroup] {
        var order: [SessionKey] = []
        var bySession: [SessionKey: [SearchResult]] = [:]
        for result in results {
            if bySession[result.session] == nil { order.append(result.session) }
            bySession[result.session, default: []].append(result)
        }
        return order.compactMap { bySession[$0].map(SearchGroup.init(results:)) }
    }
}
