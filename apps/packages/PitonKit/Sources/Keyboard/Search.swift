import Foundation

/// Settings › Keyboard's search: words match action names, keys match shortcuts. Modifier words (`cmd`, `shift`, `opt`,
/// `alt`, `ctrl`, …), `enter`/`return`, `esc`/`escape`, and symbols (`⇧⌘`, `⌘R`) are key terms; so is a token that
/// names a key right after a key term (`opt w`, `cmd shift k`). Everything else is a name word. A row matches when every
/// name word is in its title and, with key terms, one of its shortcuts has every one of them.
public struct KeymapSearch: Sendable, Hashable {
    /// A key term: a modifier, or a key.
    public enum KeyTerm: Sendable, Hashable {
        case modifier(Modifier)
        case key(Key)
    }

    public let words: [String]
    public let keys: [KeyTerm]

    public init(_ query: String) {
        var words: [String] = []
        var keys: [KeyTerm] = []
        var afterKey = false
        let tokens = query.lowercased().split { $0.isWhitespace || $0 == "+" }.map(String.init)
        for token in tokens {
            if let modifier = Self.modifierWords[token] {
                keys.append(.modifier(modifier))
                afterKey = true
            } else if let key = Self.alwaysKeys[token] {
                keys.append(.key(key))
                afterKey = true
            } else if let symbols = Self.symbols(token) {
                keys += symbols
                afterKey = true
            } else if afterKey, let key = Self.key(named: token) {
                keys.append(.key(key))
            } else {
                words.append(token)
                afterKey = false
            }
        }
        self.words = words
        self.keys = keys
    }

    public var isEmpty: Bool { words.isEmpty && keys.isEmpty }

    /// Whether a row with `title` and these shortcuts matches.
    public func matches(title: String, sequences: [KeySequence]) -> Bool {
        let lowered = title.lowercased()
        guard words.allSatisfy({ lowered.contains($0) }) else { return false }
        guard !keys.isEmpty else { return true }
        return sequences.contains { sequence in
            keys.allSatisfy { term in
                switch term {
                case .modifier(let modifier): sequence.chords.contains { $0.modifiers.contains(modifier) }
                case .key(let key): sequence.chords.contains { $0.key == key }
                }
            }
        }
    }

    static let modifierWords: [String: Modifier] = [
        "cmd": .command, "command": .command, "shift": .shift, "opt": .option, "option": .option, "alt": .option,
        "ctrl": .control, "control": .control,
    ]

    /// Words that are always keys: they name nothing else.
    static let alwaysKeys: [String: Key] = [
        "enter": .return, "return": .return, "esc": .escape, "escape": .escape,
    ]

    static let symbolModifiers: [Character: Modifier] = ["⌘": .command, "⇧": .shift, "⌥": .option, "⌃": .control]
    static let symbolKeys: [Character: Key] = [
        "↩": .return, "⎋": .escape, "⇥": .tab, "⌫": .delete, "⌦": .forwardDelete, "↑": .up, "↓": .down, "←": .left,
        "→": .right,
    ]

    /// A token of symbols (`⇧⌘`, `⌘R`, `⌥↩`): its modifiers, then a key after them when there's one. nil when it doesn't
    /// start with a symbol.
    static func symbols(_ token: String) -> [KeyTerm]? {
        guard let first = token.first, symbolModifiers[first] != nil || symbolKeys[first] != nil else { return nil }
        var terms: [KeyTerm] = []
        var rest = Substring(token)
        while let c = rest.first {
            if let modifier = symbolModifiers[c] {
                terms.append(.modifier(modifier))
            } else if let key = symbolKeys[c] {
                terms.append(.key(key))
            } else {
                break
            }
            rest = rest.dropFirst()
        }
        if !rest.isEmpty, let key = key(named: String(rest)) { terms.append(.key(key)) }
        return terms
    }

    /// A key a token names: its file name (`k`, `tab`, `f5`, `left_bracket`), a character it types (`.`), or a word for
    /// it (`space`, `delete`, `up`).
    static func key(named token: String) -> Key? {
        let words: [String: Key] = [
            "space": .space, "tab": .tab, "delete": .delete, "backspace": .delete, "up": .up, "down": .down,
            "left": .left, "right": .right,
        ]
        if let key = words[token] { return key }
        if let key = Key(rawValue: token) { return key }
        if token.count == 1, let c = token.first, let key = Key(usCharacter: c) { return key }
        return nil
    }
}
