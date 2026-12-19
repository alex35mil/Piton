import Foundation

/// Key presses into actions: a state machine over the keymap's resolution. `idle` or `pending(prefix)`. A press that
/// completes a binding runs it; one that starts (or extends) longer bindings waits for the next; in `pending`, Esc or
/// anything else cancels and is dropped. No timeout. The platform feeds presses and does what `Outcome` says.
public struct SequenceMatcher: Sendable, Hashable {
    public enum State: Sendable, Hashable {
        case idle
        case pending([KeyChord])
    }

    /// What to do with the press.
    public enum Outcome: Sendable, Hashable {
        /// Run it; the key goes nowhere else.
        case run(AppAction)
        /// Wait for the next key; this one goes nowhere else.
        case pending([KeyChord])
        /// The pending sequence ended without an action; this key goes nowhere else.
        case cancelled
        /// A winning `false`: nothing runs, the key goes nowhere else.
        case off
        /// Not the keymap's: the key goes on (to the menus, the focused view).
        case passThrough
    }

    public private(set) var state: State = .idle

    public init() {}

    public mutating func press(_ chord: KeyChord, keymap: Keymap, path: [KeymapContext]) -> Outcome {
        switch state {
        case .idle:
            return advance([chord], keymap: keymap, path: path, cancelling: false)
        case .pending(let prefix):
            if chord == KeyChord(.escape) {
                state = .idle
                return .cancelled
            }
            return advance(prefix + [chord], keymap: keymap, path: path, cancelling: true)
        }
    }

    /// Focus moved, or something else ended the wait.
    public mutating func cancel() {
        state = .idle
    }

    private mutating func advance(
        _ chords: [KeyChord], keymap: Keymap, path: [KeymapContext], cancelling: Bool
    ) -> Outcome {
        switch keymap.resolve(KeySequence(chords), on: path) {
        case .action(let action):
            state = .idle
            return .run(action)
        case .prefix:
            state = .pending(chords)
            return .pending(chords)
        case .off:
            state = .idle
            return cancelling ? .cancelled : .off
        case .unbound:
            state = .idle
            return cancelling ? .cancelled : .passThrough
        }
    }
}

/// This device's copy of the host's keymap blocks, for starting offline: kept from every pushed daemon state.
public struct KeymapCache {
    let defaults: UserDefaults
    static let key = "keyboard.shortcuts"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    public func cache(_ state: DaemonState) {
        guard let data = try? JSONEncoder().encode(state.keyboardShortcuts) else { return }
        defaults.set(data, forKey: Self.key)
    }

    public func blocks() -> [KeymapBlockWire] {
        guard let data = defaults.data(forKey: Self.key) else { return [] }
        return (try? JSONDecoder().decode([KeymapBlockWire].self, from: data)) ?? []
    }
}

/// The command palette's matching: the query's characters appear in the title in order, ignoring case. Higher is
/// better: characters at word starts and runs of consecutive characters count more. nil: no match.
public enum FuzzyMatch {
    public static func score(_ query: String, in title: String) -> Int? {
        best(query, in: title)?.score
    }

    /// The characters of `title` the best-scoring match found, in order: what a view highlights. nil: no match; empty for
    /// an empty query.
    public static func matched(_ query: String, in title: String) -> [String.Index]? {
        guard let found = best(query, in: title) else { return nil }
        let indices = Array(title.indices)
        return found.offsets.map { indices[$0] }
    }

    /// The best of every place the query's first character starts, each continued greedily.
    private static func best(_ query: String, in title: String) -> (score: Int, offsets: [Int])? {
        let query = Array(query.lowercased().filter { !$0.isWhitespace })
        guard let first = query.first else { return (0, []) }
        // Lowercased one character at a time, so offsets stay the title's (a character can lowercase to several).
        let chars = title.map { Character($0.lowercased().first.map(String.init) ?? String($0)) }
        return chars.indices.filter { chars[$0] == first }
            .compactMap { match(query, in: chars, from: $0) }
            .max { $0.score < $1.score }
    }

    private static func match(_ query: [Character], in chars: [Character], from start: Int) -> (
        score: Int, offsets: [Int]
    )? {
        var score = 0
        var offsets: [Int] = []
        var index = start
        var previous: Int?
        for wanted in query {
            guard index < chars.count, let found = chars[index...].firstIndex(of: wanted) else { return nil }
            score += 1
            if found == 0 || !(chars[found - 1].isLetter || chars[found - 1].isNumber) { score += 3 }
            if let previous, found == previous + 1 { score += 2 }
            offsets.append(found)
            previous = found
            index = found + 1
        }
        return (score, offsets)
    }

    /// `items` matching `query`, best first; ties keep their order.
    public static func rank<T>(_ items: [T], query: String, title: (T) -> String) -> [T] {
        items.enumerated()
            .compactMap { offset, item in score(query, in: title(item)).map { (item, $0, offset) } }
            .sorted { $0.1 != $1.1 ? $0.1 > $1.1 : $0.2 < $1.2 }
            .map(\.0)
    }
}
