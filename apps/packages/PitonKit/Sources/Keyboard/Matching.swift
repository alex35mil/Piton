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

/// A search's match with one row, in every picker and searchable menu: each of the query's words (split at whitespace)
/// matches the row's title or one of its keywords, in any order. A word matches a text when its characters appear there
/// in order, ignoring case; characters at word starts and runs of consecutive characters score more. A word the title
/// matches counts there, whatever the keywords hold.
public struct FuzzyMatch {
    /// One word's match in one text: its score, and the offsets of the characters it found, in order.
    private struct Found {
        let score: Int
        let offsets: [Int]
    }

    /// Where a word matched.
    private enum Place {
        case title(Found)
        /// Not in the title: every keyword that matches it, best first. Never empty.
        case keywords([(keyword: String, found: Found)])
    }

    private let title: String
    private let places: [Place]

    /// nil: a word matches neither the title nor a keyword. A query without words matches everything.
    public init?(_ query: String, title: String, keywords: [String] = []) {
        var places: [Place] = []
        for word in query.split(whereSeparator: \.isWhitespace) {
            let word = Array(word.lowercased())
            if let found = Self.best(word, in: title) {
                places.append(.title(found))
                continue
            }
            let matching = keywords.compactMap { keyword in
                Self.best(word, in: keyword).map { (keyword: keyword, found: $0) }
            }
            guard !matching.isEmpty else { return nil }
            places.append(.keywords(matching.sorted { $0.found.score > $1.found.score }))
        }
        self.title = title
        self.places = places
    }

    /// `items` matching `query`, best first: more words matched in the title, then the higher score (the sum of each
    /// word's best); ties keep their order.
    public static func rank<T>(
        _ items: [T], query: String, title: (T) -> String, keywords: (T) -> [String] = { _ in [] }
    ) -> [T] {
        items.enumerated()
            .compactMap { offset, item in
                FuzzyMatch(query, title: title(item), keywords: keywords(item))
                    .map { (item: item, rank: $0.rank, offset: offset) }
            }
            .sorted { $0.rank != $1.rank ? $0.rank > $1.rank : $0.offset < $1.offset }
            .map(\.item)
    }

    private var rank: (titleWords: Int, score: Int) {
        places.reduce(into: (titleWords: 0, score: 0)) { rank, place in
            switch place {
            case .title(let found):
                rank.titleWords += 1
                rank.score += found.score
            case .keywords(let matching):
                rank.score += matching[0].found.score
            }
        }
    }

    /// The title's characters to highlight, in order: where its words matched.
    public var titleHighlight: [String.Index] {
        let offsets = places.flatMap { place -> [Int] in
            switch place {
            case .title(let found): return found.offsets
            case .keywords: return []
            }
        }
        return Self.indices(offsets, in: title)
    }

    /// The characters of the row's subtitle to highlight, in order: each word the title doesn't match, at the best
    /// matching keyword the subtitle shows. A word whose keywords it doesn't show isn't highlighted.
    public func highlight(inSubtitle subtitle: String) -> [String.Index] {
        let offsets = places.flatMap { place -> [Int] in
            switch place {
            case .title: return []
            case .keywords(let matching):
                for (keyword, found) in matching {
                    guard let shown = subtitle.range(of: keyword) else { continue }
                    let start = subtitle.distance(from: subtitle.startIndex, to: shown.lowerBound)
                    return found.offsets.map { start + $0 }
                }
                return []
            }
        }
        return Self.indices(offsets, in: subtitle)
    }

    /// `offsets` as indices of `text`, in order, each once (two words can match the same characters).
    private static func indices(_ offsets: [Int], in text: String) -> [String.Index] {
        let indices = Array(text.indices)
        return Set(offsets).sorted().map { indices[$0] }
    }

    /// The best of every place the word's first character starts, each continued greedily. `word` is lowercased.
    private static func best(_ word: [Character], in text: String) -> Found? {
        // Lowercased one character at a time, so offsets stay the text's (a character can lowercase to several).
        let chars = text.map { Character($0.lowercased().first.map(String.init) ?? String($0)) }
        return chars.indices.filter { chars[$0] == word.first }
            .compactMap { match(word, in: chars, from: $0) }
            .max { $0.score < $1.score }
    }

    private static func match(_ word: [Character], in chars: [Character], from start: Int) -> Found? {
        var score = 0
        var offsets: [Int] = []
        var index = start
        var previous: Int?
        for wanted in word {
            guard index < chars.count, let found = chars[index...].firstIndex(of: wanted) else { return nil }
            score += 1
            if found == 0 || !(chars[found - 1].isLetter || chars[found - 1].isNumber) { score += 3 }
            if let previous, found == previous + 1 { score += 2 }
            offsets.append(found)
            previous = found
            index = found + 1
        }
        return Found(score: score, offsets: offsets)
    }
}
