import Foundation

/// Where what was searched for is in a message's text as it's drawn: the host says which messages have it, this which
/// characters to mark.
public enum TextMatcher: Sendable, Hashable {
    /// Find's text, as typed, in any case.
    case phrase(String)
    /// A search's words, each the start of a word, in any case and with or without its accents.
    case words([String])

    /// The matches in `text`, in order, none overlapping another.
    public func ranges(in text: String) -> [NSRange] {
        let string = text as NSString
        switch self {
        case .phrase(let phrase):
            return Self.occurrences(of: phrase, in: string, options: [.caseInsensitive]) { _ in true }
        case .words(let words):
            let found = words.flatMap { word in
                Self.occurrences(of: word, in: string, options: [.caseInsensitive, .diacriticInsensitive]) {
                    Self.startsWord($0, in: string)
                }
            }
            .sorted { ($0.location, -$0.length) < ($1.location, -$1.length) }
            // A word that starts another ("sign", "signing") marks the longer one once.
            return found.reduce(into: []) { kept, range in
                if range.location >= kept.last.map(NSMaxRange) ?? 0 { kept.append(range) }
            }
        }
    }

    private static func occurrences(
        of wanted: String, in string: NSString, options: NSString.CompareOptions, where counts: (Int) -> Bool
    ) -> [NSRange] {
        guard !wanted.isEmpty else { return [] }
        var ranges: [NSRange] = []
        var from = 0
        while from < string.length {
            let rest = NSRange(location: from, length: string.length - from)
            let found = string.range(of: wanted, options: options, range: rest)
            guard found.location != NSNotFound, found.length > 0 else { break }
            if counts(found.location) {
                ranges.append(found)
                from = NSMaxRange(found)
            } else {
                from = found.location + 1
            }
        }
        return ranges
    }

    private static func startsWord(_ location: Int, in string: NSString) -> Bool {
        guard location > 0 else { return true }
        let before = string.substring(with: string.rangeOfComposedCharacterSequence(at: location - 1))
        return !before.unicodeScalars.contains { CharacterSet.alphanumerics.contains($0) }
    }
}
