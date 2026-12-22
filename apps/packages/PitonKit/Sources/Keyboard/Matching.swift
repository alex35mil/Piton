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
/// in order, ignoring case, and counts where it scores best (`FuzzyScore`): letters scattered over a title don't hide a
/// whole word in a keyword.
public struct FuzzyMatch {
    /// A text of the row that a word can match.
    private enum Field {
        case title
        case keyword(String)
    }

    private struct FieldMatch {
        let field: Field
        let score: FuzzyScore
    }

    private let title: String
    /// Each word's matches: the title's first, then the keywords' in their order. Never empty.
    private let words: [[FieldMatch]]

    /// nil: a word matches neither the title nor a keyword. A query without words matches everything.
    public init?(_ query: String, title: String, keywords: [String] = []) {
        let query = query.split(whereSeparator: \.isWhitespace)
        let fields =
            query.isEmpty
            ? []
            : [(Field.title, SearchedText(title))] + keywords.map { (Field.keyword($0), SearchedText($0)) }
        var words: [[FieldMatch]] = []
        for word in query {
            let word = Array(word.lowercased())
            let matches = fields.compactMap { field, text in
                FuzzyScore(word, in: text).map { FieldMatch(field: field, score: $0) }
            }
            guard !matches.isEmpty else { return nil }
            words.append(matches)
        }
        self.title = title
        self.words = words
    }

    /// `items` matching `query`, best first: the higher score (the sum of each word's best), then more words that count
    /// in the title; ties keep their order.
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

    private var rank: (score: Int, titleWords: Int) {
        words.compactMap(Self.best).reduce(into: (score: 0, titleWords: 0)) { rank, match in
            rank.score += match.score.points
            switch match.field {
            case .title: rank.titleWords += 1
            case .keyword: break
            }
        }
    }

    /// The best-scoring match; the first of equals, so the title before a keyword.
    private static func best(_ matches: [FieldMatch]) -> FieldMatch? {
        matches.reduce(nil) { best, match in
            guard let best, best.score.points >= match.score.points else { return match }
            return best
        }
    }

    /// The characters to highlight in the row's two lines, in order: each word at its best match among the title and the
    /// keywords the subtitle shows. A word that only matches keywords it doesn't show isn't highlighted.
    public func highlights(subtitle: String?) -> (title: [String.Index], subtitle: [String.Index]) {
        let subtitle = subtitle ?? ""
        var titleOffsets: [Int] = []
        var subtitleOffsets: [Int] = []
        for matches in words {
            let visible = matches.filter { match in
                switch match.field {
                case .title: true
                case .keyword(let keyword): subtitle.contains(keyword)
                }
            }
            guard let match = Self.best(visible) else { continue }
            switch match.field {
            case .title:
                titleOffsets += match.score.offsets
            case .keyword(let keyword):
                guard let shown = subtitle.range(of: keyword) else { continue }
                let start = subtitle.distance(from: subtitle.startIndex, to: shown.lowerBound)
                subtitleOffsets += match.score.offsets.map { start + $0 }
            }
        }
        return (Self.indices(titleOffsets, in: title), Self.indices(subtitleOffsets, in: subtitle))
    }

    /// `offsets` as indices of `text`, in order, each once (two words can match the same characters).
    private static func indices(_ offsets: [Int], in text: String) -> [String.Index] {
        let indices = Array(text.indices)
        return Set(offsets).sorted().map { indices[$0] }
    }
}

/// A text prepared for matching: what `FuzzyScore` compares, and what each character adds for its place.
private struct SearchedText {
    /// Lowercased one character at a time, so offsets stay the text's (a character can lowercase to several).
    let characters: [Character]
    let bonuses: [Int]

    init(_ text: String) {
        let original = Array(text)
        characters = original.map(Self.lowercased)
        bonuses = WordStart.bonuses(original)
    }

    private static func lowercased(_ character: Character) -> Character {
        if let ascii = character.asciiValue {
            return (65...90).contains(ascii) ? Character(UnicodeScalar(ascii + 32)) : character
        }
        return character.lowercased().first ?? character
    }

    /// Whether the characters of `word` appear in order: a quick no for most texts.
    func contains(_ word: [Character]) -> Bool {
        var wanted = word[...]
        for character in characters where character == wanted.first {
            wanted.removeFirst()
        }
        return wanted.isEmpty
    }
}

/// How well one word matches one text, at the best placement of its characters. Scored as nucleo does (Helix's matcher,
/// which Zed's pickers use): points for each character, more at a word's start and in a run, fewer for each gap.
private struct FuzzyScore {
    let points: Int
    /// The characters found, in order.
    let offsets: [Int]

    private static let character = 16
    /// The least a character that continues a run adds; a run keeps the bonus it started with when that's more.
    private static let run = 4
    private static let gapStart = 3
    private static let gapExtension = 1
    /// How much more the word's first character's bonus counts.
    private static let firstCharacterFactor = 2

    /// The best placement of the word's characters so far that ends at one offset.
    private struct Placement {
        let points: Int
        /// The bonus its current run carries on.
        let runBonus: Int
        /// Where the character before is.
        let previous: Int?
    }

    /// nil: `text` doesn't have the characters of `word` (lowercased, not empty) in order.
    init?(_ word: [Character], in text: SearchedText) {
        guard !word.isEmpty, text.contains(word) else { return nil }
        let chars = text.characters
        let bonuses = text.bonuses

        // One row per character of the word: its placements by offset, each from the best of the row before.
        var rows: [[Placement?]] = [
            chars.indices.map { offset in
                guard chars[offset] == word[0] else { return nil }
                return Placement(
                    points: Self.character + bonuses[offset] * Self.firstCharacterFactor, runBonus: bonuses[offset],
                    previous: nil)
            }
        ]
        for wanted in word.dropFirst() {
            rows.append(Self.row(placing: wanted, after: rows[rows.count - 1], in: chars, bonuses: bonuses))
        }

        var end: (offset: Int, points: Int)?
        for (offset, placement) in rows[rows.count - 1].enumerated() {
            guard let placement, placement.points > end?.points ?? -1 else { continue }
            end = (offset, placement.points)
        }
        guard let end else { return nil }
        points = end.points
        var offsets: [Int] = []
        var next: Int? = end.offset
        for row in rows.reversed() {
            guard let offset = next else { break }
            offsets.append(offset)
            next = row[offset]?.previous
        }
        self.offsets = offsets.reversed()
    }

    /// The placements of the word's next character, `wanted`, after those of the one before it.
    private static func row(
        placing wanted: Character, after before: [Placement?], in chars: [Character], bonuses: [Int]
    ) -> [Placement?] {
        var row = [Placement?](repeating: nil, count: chars.count)
        // The best placement that ends with at least one character between it and the current offset, less the gap.
        var gap: (points: Int, end: Int)?
        for offset in chars.indices.dropFirst() {
            if let open = gap { gap = (max(0, open.points - gapExtension), open.end) }
            if offset >= 2, let placement = before[offset - 2] {
                let points = max(0, placement.points - gapStart)
                if points > gap?.points ?? -1 { gap = (points, offset - 2) }
            }
            guard chars[offset] == wanted else { continue }
            let bonus = bonuses[offset]
            let skipped = gap.map {
                Placement(points: $0.points + character + bonus, runBonus: bonus, previous: $0.end)
            }
            let continued = before[offset - 1].map { placement in
                let runBonus = max(placement.runBonus, run, bonus >= WordStart.standard ? bonus : 0)
                return Placement(
                    points: placement.points + character + max(runBonus, bonus), runBonus: runBonus,
                    previous: offset - 1)
            }
            if let skipped, skipped.points >= continued?.points ?? 0 {
                row[offset] = skipped
            } else {
                row[offset] = continued
            }
        }
        return row
    }
}

/// What a character adds to a score for its place: at the start of a word, or inside one.
private enum WordStart {
    static let standard = 8
    private static let afterSpace = 10
    private static let afterDelimiter = 9
    /// A capital in camelCase, or the first digit of a number.
    private static let inner = 5

    private enum Kind {
        case space, delimiter, symbol, lowercase, uppercase, letter, digit

        init(_ character: Character) {
            // ASCII first: the Unicode properties below are slow to look up, and a search asks for every character.
            if let ascii = character.asciiValue {
                switch ascii {
                case 97...122: self = .lowercase
                case 65...90: self = .uppercase
                case 48...57: self = .digit
                case 9...13, 32: self = .space
                default: self = "/,:;|".contains(character) ? .delimiter : .symbol
                }
            } else if character.isWhitespace {
                self = .space
            } else if character.isNumber {
                self = .digit
            } else if character.isLowercase {
                self = .lowercase
            } else if character.isUppercase {
                self = .uppercase
            } else if character.isLetter {
                self = .letter
            } else {
                self = .symbol
            }
        }
    }

    /// What each character of `text` adds.
    static func bonuses(_ text: [Character]) -> [Int] {
        var previous = Kind.space
        return text.map { character in
            let kind = Kind(character)
            defer { previous = kind }
            return bonus(kind, after: previous)
        }
    }

    private static func bonus(_ kind: Kind, after previous: Kind) -> Int {
        switch kind {
        case .space: return afterSpace
        case .delimiter: return 0
        case .symbol: return standard
        case .lowercase, .uppercase, .letter, .digit: break
        }
        switch (previous, kind) {
        case (.space, _): return afterSpace
        case (.delimiter, _): return afterDelimiter
        case (.symbol, _): return standard
        case (.lowercase, .uppercase), (.lowercase, .digit), (.uppercase, .digit), (.letter, .digit): return inner
        case (.lowercase, _), (.uppercase, _), (.letter, _), (.digit, _): return 0
        }
    }
}
