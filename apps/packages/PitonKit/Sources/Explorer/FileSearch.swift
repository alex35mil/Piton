import Foundation

/// Finding files by name or path among a checkout's, best first.
public enum FileSearch {
    /// The most files a search lists.
    public static let maxFound = 200
    /// The most files a search ranks: a letter or two match most of a large checkout, and ranking them all would lag
    /// behind the typing.
    private static let maxRanked = 3_000

    /// The paths that match `query`, best first; nil when cancelled. A word counts most in the file's name. Of more than
    /// it ranks, those with the words whole in their names come first.
    public static func rank(_ paths: [String], query: String) -> [String]? {
        let words = query.lowercased().split(whereSeparator: \.isWhitespace).map { Array($0.utf8) }
        let whole = query.lowercased().split(whereSeparator: \.isWhitespace)
        var named: [String] = []
        var others: [String] = []
        for path in paths {
            if named.count == maxRanked { break }
            if Task.isCancelled { return nil }
            // Most paths lack the words' letters in order: a cheap look leaves the ranking few.
            let lowercased = path.lowercased()
            let text = lowercased.utf8
            let matches = words.allSatisfy { word in
                var next = word.startIndex
                for byte in text where next < word.endIndex && byte == word[next] { next += 1 }
                return next == word.endIndex
            }
            guard matches else { continue }
            let name = lowercased[
                (lowercased.lastIndex(of: "/").map(lowercased.index(after:)) ?? lowercased.startIndex)...]
            if whole.allSatisfy({ name.contains($0) }) {
                named.append(path)
            } else if others.count < maxRanked {
                others.append(path)
            }
        }
        let ranked = FuzzyMatch.rank(
            Array((named + others).prefix(maxRanked)), query: query,
            title: { $0.split(separator: "/").last.map(String.init) ?? $0 },
            keywords: { [$0] })
        return Task.isCancelled ? nil : Array(ranked.prefix(maxFound))
    }

    /// Where `query` matched `path`: the characters of its name, and of the folder it's in.
    public static func highlights(_ query: String, path: String) -> (name: [Int], folder: [Int]) {
        let folder = path.lastIndex(of: "/").map { path.distance(from: path.startIndex, to: $0) }
        let start = folder.map { $0 + 1 } ?? 0
        guard let match = FuzzyMatch(query, title: String(path.dropFirst(start)), keywords: [path]) else {
            return ([], [])
        }
        let name = String(path.dropFirst(start))
        let (inName, inPath) = match.highlights(subtitle: path)
        let offsets = inPath.map { path.distance(from: path.startIndex, to: $0) }
        let own = inName.map { name.distance(from: name.startIndex, to: $0) }
        return (
            Set(own + offsets.filter { $0 >= start }.map { $0 - start }).sorted(),
            offsets.filter { $0 < folder ?? 0 }
        )
    }
}
