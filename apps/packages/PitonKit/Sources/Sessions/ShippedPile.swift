/// A run of shipped sessions, one after another in a parent's group, that the session list shows as a pile: each card is
/// covered by the next one but for its first line. The order stays the group's, so a group has a pile for each run
/// between its other cards.
public struct ShippedPile: Sendable, Hashable {
    /// The run's sessions, top to bottom: the covered ones, then the last one too when nothing covers it.
    public let sessions: [SessionKey]
}

/// How the session list shows a group's shipped sessions.
public enum ShippedCards: Sendable, Hashable {
    /// Each card whole.
    case whole
    /// In piles, but those with a session among `expanded`: a task that ships into an expanded pile leaves it expanded.
    case piled(expanded: Set<SessionKey>)
}

extension ShippedPile {
    /// A pile and where it is among a group's children.
    struct Place: Hashable {
        let pile: ShippedPile
        /// The run, by the children's indices.
        let run: Range<Int>
        /// Those of the run the next card covers.
        let covered: Range<Int>
    }

    /// The piles among a group's `children`. The card after a run covers its last one; with none there (the group's end, or a
    /// nested group whose header has no surface), that one stays whole, and a run of only one is no pile.
    static func places(among children: [GroupedSessions.Child]) -> [Place] {
        var places: [Place] = []
        var start = 0
        while start < children.count {
            let run = start..<(children[start...].firstIndex { $0.shipped == nil } ?? children.count)
            start = run.upperBound + 1
            let coversLast = run.upperBound < children.count && children[run.upperBound].hasCard
            let covered = coversLast ? run : run.dropLast()
            guard !covered.isEmpty else { continue }
            places.append(
                Place(
                    pile: ShippedPile(sessions: children[run].compactMap { $0.shipped?.key }), run: run,
                    covered: covered))
        }
        return places
    }
}

extension GroupedSessions.Child {
    /// Its session, when that can be in a pile.
    fileprivate var shipped: SessionEntry? {
        switch self {
        case .session(let session): session.piles ? session : nil
        case .group: nil
        }
    }

    /// Whether its first row is a card, which can cover another: a parent without a chat has only a header.
    fileprivate var hasCard: Bool {
        switch self {
        case .session: true
        case .group(let group): group.chat != nil
        }
    }
}

extension SessionEntry {
    /// Whether its card says Shipped and nothing on it is the user's to come back to: not while it's flagged.
    fileprivate var piles: Bool {
        guard flag == nil else { return false }
        switch state {
        case .live(let live):
            switch live.status {
            case .idle: return stage == .shipped
            case .working, .needsInput, .stopping: return false
            }
        case .creating, .stopped, .failed, .deleting, .deleteFailed, .clearFailed: return false
        }
    }
}
