import Foundation

/// Part of a conversation's text as a Markdown quote: each of its lines after `>`, code still code.
public struct Quote: Sendable, Hashable {
    /// A piece of the quoted text, in order.
    public enum Part: Sendable, Hashable {
        case text(String)
        /// Code inside a line.
        case inlineCode(String)
        /// Lines of code, on lines of their own, in `language` when it's known.
        case code(String, language: String?)
    }

    public let markdown: String

    /// Nil when there's nothing to quote: no text but spaces and line breaks.
    public init?(_ parts: [Part]) {
        var text = ""
        for part in parts {
            switch part {
            case .text(let string): text += string
            case .inlineCode(let code): text += Self.inline(code)
            case .code(let code, let language):
                if !text.isEmpty, !text.hasSuffix("\n") { text += "\n" }
                text += Self.fenced(code, language: language)
            }
        }
        var lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        while let first = lines.first, first.allSatisfy(\.isWhitespace) { lines.removeFirst() }
        while let last = lines.last, last.allSatisfy(\.isWhitespace) { lines.removeLast() }
        guard !lines.isEmpty else { return nil }
        markdown = lines.map { $0.isEmpty ? ">" : "> \($0)" }.joined(separator: "\n")
    }

    /// `code` between more backticks than it has in a row, apart from one at its start or end.
    private static func inline(_ code: String) -> String {
        guard !code.allSatisfy(\.isWhitespace) else { return code }
        let marks = String(repeating: "`", count: longestRun(in: code) + 1)
        let room = code.hasPrefix("`") || code.hasSuffix("`") ? " " : ""
        return marks + room + code + room + marks
    }

    /// `code` in a fence longer than any run of backticks in it, each on a line of its own.
    private static func fenced(_ code: String, language: String?) -> String {
        let fence = String(repeating: "`", count: max(longestRun(in: code) + 1, 3))
        return "\(fence)\(language ?? "")\n\(code)\n\(fence)\n"
    }

    private static func longestRun(in code: String) -> Int {
        code.split { $0 != "`" }.map(\.count).max() ?? 0
    }
}
