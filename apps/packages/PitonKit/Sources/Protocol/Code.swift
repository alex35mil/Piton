import Foundation

// Highlighted code and file diffs: `code.highlight`, `session.file_review`, and `session.tool_diff` replies.
// Mirrored from the daemon: see `Protocol.swift` (`cli/src/code/`, `cli/src/session/file_change.rs`).

/// What a run of code is: one fixed set across every language, in the core's order: a run's meaning travels as its place
/// here. Themes color each (`color.syntax.<meaning>`).
public enum CodeMeaning: String, Sendable, Hashable, CaseIterable {
    case keyword, type, module, function, variable, property, constant, number, string, escape, comment, `operator`,
        punctuation, tag, attribute, label, heading, link
}

/// A run of one line's text with one meaning; nil is plain text.
public struct CodeRun: Sendable, Hashable {
    public let text: String
    public let meaning: CodeMeaning?

    public init(text: String, meaning: CodeMeaning? = nil) {
        self.text = text
        self.meaning = meaning
    }
}

/// Code as lines of runs; each line stands alone (a comment spanning lines is a run on each).
public struct HighlightedCode: Sendable, Hashable {
    /// The language the core highlighted it as; nil when it came back plain.
    public let language: String?
    public let lines: [[CodeRun]]

    public init(language: String? = nil, lines: [[CodeRun]]) {
        self.language = language
        self.lines = lines
    }
}

/// `{language?, text, runs?}`: every line of `text` ends with a newline, and `runs` is base64 of three bytes a run, in the
/// text's order: its length in UTF-16 units (little-endian), then its meaning, 0 for plain and from 1 as `CodeMeaning`
/// lists them. A line's runs cover it without its newline. Without `runs`, all of it is plain.
extension HighlightedCode: Decodable {
    private enum CodingKeys: String, CodingKey {
        case language, text, runs
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        language = try container.decodeIfPresent(String.self, forKey: .language)
        let text = try container.decode(String.self, forKey: .text)
        let runs = try container.decodeIfPresent(Data.self, forKey: .runs)
        guard let lines = Self.lines(text, runs: runs.map(Array.init)) else {
            throw DecodingError.dataCorruptedError(
                forKey: .runs, in: container, debugDescription: "the runs don't cover the text's lines")
        }
        self.lines = lines
    }

    /// The text's lines as their runs; nil when the runs don't fit them.
    private static func lines(_ text: String, runs: [UInt8]?) -> [[CodeRun]]? {
        let units = Array(text.utf16)
        let newline = UInt16(UInt8(ascii: "\n"))
        guard units.isEmpty || units.last == newline else { return nil }
        var lines: [[CodeRun]] = []
        var start = 0
        var next = 0
        while start < units.count {
            guard let end = units[start...].firstIndex(of: newline) else { return nil }
            var line: [CodeRun] = []
            if let runs {
                while start < end {
                    guard next + 2 < runs.count else { return nil }
                    let length = Int(runs[next]) | Int(runs[next + 1]) << 8
                    let meaning = Int(runs[next + 2])
                    guard length > 0, start + length <= end, meaning <= CodeMeaning.allCases.count else { return nil }
                    line.append(
                        CodeRun(
                            text: String(decoding: units[start..<start + length], as: UTF16.self),
                            meaning: meaning == 0 ? nil : CodeMeaning.allCases[meaning - 1]))
                    start += length
                    next += 3
                }
            } else if start < end {
                line = [CodeRun(text: String(decoding: units[start..<end], as: UTF16.self))]
            }
            lines.append(line)
            start = end + 1
        }
        return next == runs?.count ?? 0 ? lines : nil
    }
}

/// Two versions of a file, compared: which lines changed, in order, and the lines shown of each version.
public struct CodeDiff: Sendable, Hashable {
    /// A stretch of lines. `old` and `new` are its first line's number in each version, from 1.
    public enum Block: Sendable, Hashable {
        case same(old: Int, new: Int, lines: Int)
        /// `removed` lines, with `added` ones in their place; either can be 0.
        case changed(old: Int, removed: Int, new: Int, added: Int)
        /// Unchanged lines left out.
        case gap(lines: Int)
    }

    /// One version's shown lines.
    public struct Side: Sendable, Hashable {
        public let code: HighlightedCode
        /// By line, from 0 in `code`: the parts the other version's line in its place doesn't have, in UTF-16 units.
        public let marks: [Int: [Range<Int>]]

        public init(code: HighlightedCode, marks: [Int: [Range<Int>]] = [:]) {
            self.code = code
            self.marks = marks
        }
    }

    public let blocks: [Block]
    /// The removed lines. An unchanged one is only in `new`: its text is the same.
    public let old: Side
    /// The unchanged and the added lines.
    public let new: Side

    /// Nil when the blocks don't cover both sides' lines.
    public init?(blocks: [Block], old: Side, new: Side) {
        var (oldLines, newLines) = (0, 0)
        for block in blocks {
            switch block {
            case .same(_, _, let lines):
                guard lines >= 0 else { return nil }
                newLines += lines
            case .changed(_, let removed, _, let added):
                guard removed >= 0, added >= 0 else { return nil }
                oldLines += removed
                newLines += added
            case .gap: break
            }
        }
        guard oldLines == old.code.lines.count, newLines == new.code.lines.count else { return nil }
        self.blocks = blocks
        self.old = old
        self.new = new
    }

    /// Whether any line was removed or added.
    public var hasChanges: Bool {
        blocks.contains { block in
            switch block {
            case .changed: true
            case .same, .gap: false
            }
        }
    }
}

extension CodeDiff: Decodable {
    private enum CodingKeys: String, CodingKey {
        case blocks, old, new
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let diff = CodeDiff(
            blocks: try container.decode([Block].self, forKey: .blocks),
            old: try container.decode(Side.self, forKey: .old), new: try container.decode(Side.self, forKey: .new))
        guard let diff else {
            throw DecodingError.dataCorruptedError(
                forKey: .blocks, in: container, debugDescription: "the blocks don't cover the lines")
        }
        self = diff
    }
}

extension CodeDiff.Block: Decodable {
    private enum CodingKeys: String, CodingKey {
        case kind, old, new, lines, removed, added
    }

    private enum Kind: String, Decodable {
        case same, changed, gap
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let number = { (key: CodingKeys) in try container.decode(Int.self, forKey: key) }
        self =
            switch try container.decode(Kind.self, forKey: .kind) {
            case .same: .same(old: try number(.old), new: try number(.new), lines: try number(.lines))
            case .changed:
                .changed(
                    old: try number(.old), removed: try number(.removed), new: try number(.new),
                    added: try number(.added))
            case .gap: .gap(lines: try number(.lines))
            }
    }
}

/// `marks` is base64 of three little-endian 32-bit numbers a mark: its line, its start, and its end.
extension CodeDiff.Side: Decodable {
    private enum CodingKeys: String, CodingKey {
        case code, marks
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        code = try container.decode(HighlightedCode.self, forKey: .code)
        let bytes = Array(try container.decodeIfPresent(Data.self, forKey: .marks) ?? Data())
        func number(_ at: Int) -> Int { (0..<4).reduce(0) { $0 | Int(bytes[at + $1]) << (8 * $1) } }
        var marks: [Int: [Range<Int>]] = [:]
        for at in stride(from: 0, to: bytes.count, by: 12) {
            guard at + 12 <= bytes.count, number(at) < code.lines.count, number(at + 4) <= number(at + 8) else {
                throw DecodingError.dataCorruptedError(
                    forKey: .marks, in: container, debugDescription: "not a line with a start and an end")
            }
            marks[number(at), default: []].append(number(at + 4)..<number(at + 8))
        }
        self.marks = marks
    }
}

/// A pending dialog the core recognized as a file review: what the session state's `review` says.
public struct FileReview: Codable, Sendable, Hashable {
    public let path: String
    public let language: String?

    /// The answers, as option values every reader of pi's file review format understands.
    public static let accept = "Accept"
    public static let reject = "Reject"
}

/// A file change's diff: a pending review's (`session.file_review`) or an `edit` or `write` call's (`session.tool_diff`).
public struct FileDiff: Decodable, Sendable, Hashable {
    public enum Diff: Sendable, Hashable {
        /// Both versions of the whole file were known: each line highlighted as part of its version.
        case files(CodeDiff)
        /// They weren't: each replacement's own text, highlighted by itself.
        case hunks([Hunk])
    }

    public struct Hunk: Decodable, Sendable, Hashable {
        public let removed: HighlightedCode
        public let added: HighlightedCode
    }

    public let path: String
    public let language: String?
    public let diff: Diff

    enum CodingKeys: String, CodingKey {
        case path, language, diff
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        path = try container.decode(String.self, forKey: .path)
        language = try container.decodeIfPresent(String.self, forKey: .language)
        diff = try container.decode(Diff.self, forKey: .diff)
    }
}

extension FileDiff.Diff: Decodable {
    private enum CodingKeys: String, CodingKey {
        case kind, hunks
    }

    private enum Kind: String, Decodable {
        case files, hunks
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .kind) {
        case .files: self = .files(try CodeDiff(from: decoder))
        case .hunks: self = .hunks(try container.decode([FileDiff.Hunk].self, forKey: .hunks))
        }
    }
}
