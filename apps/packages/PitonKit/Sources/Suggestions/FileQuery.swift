import Foundation

/// The file being typed: an `@` that starts a word, and what follows it up to the caret.
public struct FileQuery: Sendable, Hashable {
    /// What's typed of its name or path.
    public let text: String

    /// Nil when the end of `text`, what's before the caret, isn't one: no `@` starts its last word (`name@host` has one inside).
    public init?(before text: String) {
        let word = text.suffix(while: { !$0.isWhitespace })
        let starts = word.indices.first { word[$0] == "@" && word[..<$0].last.map(Self.opens) ?? true }
        guard let at = starts else { return nil }
        self.text = String(word[word.index(after: at)...])
    }

    /// Whether a word can start right after `character`.
    private static func opens(_ character: Character) -> Bool { "([{<\"'`“‘«".contains(character) }

    /// The files that match, best first, the first ones while nothing is typed; nil when cancelled.
    public func matches(in files: [String]) -> [Suggestion]? {
        guard !text.isEmpty else { return files.prefix(FileSearch.maxFound).map { suggestion($0) } }
        return FileSearch.rank(files, query: text)?.map { suggestion($0) }
    }

    private func suggestion(_ path: String) -> Suggestion {
        let parts = path.split(separator: "/", omittingEmptySubsequences: false)
        let name = parts.last.map(String.init) ?? path
        let indices = Array(name.indices)
        return Suggestion(
            id: path, title: name, detail: parts.count > 1 ? .path(parts.dropLast().joined(separator: "/")) : nil,
            kind: "File",
            matched: text.isEmpty ? [] : FileSearch.highlights(text, path: path).name.map { indices[$0] })
    }
}

extension BidirectionalCollection {
    /// The longest end of it whose elements all satisfy `predicate`.
    fileprivate func suffix(while predicate: (Element) -> Bool) -> SubSequence {
        var start = endIndex
        while start > startIndex, predicate(self[index(before: start)]) { start = index(before: start) }
        return self[start...]
    }
}
