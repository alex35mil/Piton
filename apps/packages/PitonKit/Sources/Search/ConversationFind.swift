import Foundation

/// What's looked for in one conversation (Find's text, or the words of a search's result), the matches the host counted
/// over the whole conversation, and the current one. A match is an item and its place among the item's own, so it holds in a conversation that isn't loaded.
///
/// A new text starts at the newest match, since a conversation opens at its end. Looking again as messages arrive keeps
/// the current match.
public struct ConversationFind: Sendable, Equatable {
    /// One match: the item that has it, and which of the item's it is.
    public struct Place: Sendable, Hashable {
        public let item: ItemID
        public let index: Int

        public init(item: ItemID, index: Int) {
            self.item = item
            self.index = index
        }
    }

    /// The matches there are, at least one, and the current one.
    public struct Matches: Sendable, Equatable {
        /// Oldest first.
        public let items: [FindMatch]
        public let total: Int
        /// The current one's number, from 0 for the oldest.
        public fileprivate(set) var current: Int

        fileprivate init?(_ items: [FindMatch], from last: Place?) {
            let items = items.filter { $0.count > 0 }
            guard !items.isEmpty else { return nil }
            self.items = items
            total = items.reduce(0) { $0 + $1.count }
            current = total - 1
            guard let last else { return }
            // The same match, else the last one up to where it was, else the oldest.
            var before = 0
            var kept: Int?
            for match in items {
                if match.item > last.item { break }
                kept = before + (match.item == last.item ? min(last.index, match.count - 1) : match.count - 1)
                before += match.count
            }
            current = kept ?? 0
        }

        /// Where the current one is.
        public var place: Place {
            var before = 0
            for match in items {
                if current < before + match.count { return Place(item: match.item, index: current - before) }
                before += match.count
            }
            preconditionFailure("the current match is one of the matches")
        }
    }

    public enum Phase: Sendable, Equatable {
        /// Nothing to look for.
        case empty
        /// Waiting for the host; the last matches of this text, when it's looked for again.
        case searching(Matches?)
        case none
        case found(Matches)
        /// The host couldn't: why.
        case failed(String)
    }

    /// What's looked for; nil before anything is.
    public private(set) var sought: TextMatcher?
    public private(set) var phase = Phase.empty

    public init() {}

    /// Find's text, as typed.
    public var text: String {
        switch sought {
        case .phrase(let text): text
        case .words, nil: ""
        }
    }

    /// A search's `words` are looked for, around one of its results.
    public mutating func look(for words: [String]) {
        sought = .words(words)
        phase = .searching(nil)
    }

    /// The host answered: `items` have the words, oldest first, and the search's result is in `item`, the current one
    /// from its first match.
    public mutating func answered(_ items: [FindMatch], at item: ItemID) {
        guard case .searching = phase else { return }
        var items = items
        // The result has the words, whatever the count says of its text as it is now.
        if !items.contains(where: { $0.item == item && $0.count > 0 }) {
            items.removeAll { $0.item == item }
            items.insert(FindMatch(item: item, count: 1), at: items.firstIndex { $0.item > item } ?? items.endIndex)
        }
        phase = Matches(items, from: Place(item: item, index: 0)).map(Phase.found) ?? .none
    }

    /// The user changed the text: whether it's to be looked for.
    public mutating func type(_ text: String) -> Bool {
        sought = .phrase(text)
        let looks = !text.allSatisfy(\.isWhitespace)
        phase = looks ? .searching(nil) : .empty
        return looks
    }

    /// Messages arrived: whether the text is to be looked for again now. Not while the host is being asked.
    public mutating func again() -> Bool {
        switch phase {
        case .empty, .searching: return false
        case .found(let matches): phase = .searching(matches)
        case .none, .failed: phase = .searching(nil)
        }
        return true
    }

    /// The host answered: `items` have the text, oldest first.
    public mutating func answered(_ items: [FindMatch]) {
        guard case .searching(let last) = phase else { return }
        phase = Matches(items, from: last?.place).map(Phase.found) ?? .none
    }

    public mutating func failed(_ why: String) {
        guard case .searching = phase else { return }
        phase = .failed(why)
    }

    /// The matches shown: the last ones while the text is looked for again.
    public var matches: Matches? {
        switch phase {
        case .found(let matches): matches
        case .searching(let last): last
        case .empty, .none, .failed: nil
        }
    }

    /// Goes to the match after the current one (`forward`) or before it, wrapping; false without matches.
    public mutating func step(forward: Bool) -> Bool {
        guard var matches else { return false }
        matches.current = (matches.current + (forward ? 1 : matches.total - 1)) % matches.total
        switch phase {
        case .found: phase = .found(matches)
        case .searching: phase = .searching(matches)
        case .empty, .none, .failed: return false
        }
        return true
    }

    /// What the bar says of the matches; nil while there's nothing to say.
    public var summary: String? {
        switch phase {
        case .empty, .searching(nil): nil
        case .none: "No matches"
        case .found(let matches), .searching(let matches?): "\(matches.current + 1) of \(matches.total)"
        case .failed(let why): why
        }
    }
}
