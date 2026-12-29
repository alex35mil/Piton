import Foundation

/// One row of the code view: a line of runs, or a note of lines left out.
public enum CodeRow: Sendable, Hashable {
    case line(CodeLine)
    /// Unchanged lines a diff leaves out; `fold` names the ones that can be shown (`DiffFolding.open`).
    case gap(lines: Int, fold: Int? = nil)
    /// The rest, which a preview left out.
    case omitted(lines: Int)
    /// Nothing: room beside the other side's line in a side-by-side diff.
    case blank

    /// A file's lines, numbered.
    public static func file(_ code: HighlightedCode, more: Int) -> [CodeRow] {
        lines(code, numbered: true) + omitted(more)
    }

    /// A changed file's diff, its unchanged lines folded as `folding` says.
    public static func change(_ diff: CodeDiff, more: Int, folding: DiffFolding = DiffFolding()) -> [CodeRow] {
        rows(diff, folding: folding) + omitted(more)
    }

    /// The lines' text, as a copy of them gives it.
    public static func text(_ rows: [CodeRow]) -> String {
        rows.compactMap { row in
            switch row {
            case .line(let line): line.runs.map(\.text).joined() + "\n"
            case .gap, .omitted, .blank: nil
            }
        }.joined()
    }

    private static func omitted(_ more: Int) -> [CodeRow] { more > 0 ? [.omitted(lines: more)] : [] }

    /// `text`'s lines as they are, with nothing highlighted.
    public static func plain(_ text: String) -> [CodeRow] {
        text.split(separator: "\n", omittingEmptySubsequences: false).map {
            .line(CodeLine(runs: [CodeRun(text: String($0))], number: nil, change: .none))
        }
    }

    /// Code's lines, numbered from 1 when `numbered`.
    public static func lines(_ code: HighlightedCode, numbered: Bool = false) -> [CodeRow] {
        code.lines.enumerated().map { index, runs in
            .line(CodeLine(runs: runs, number: numbered ? .one(index + 1) : nil, change: .none))
        }
    }

    /// Two versions' lines as one list: a change's removed lines, then its added ones.
    /// With `folding`, unchanged lines it doesn't show are folded; without, only the ones the core left out are.
    private static func rows(_ diff: CodeDiff, folding: DiffFolding? = nil) -> [CodeRow] {
        var rows: [CodeRow] = []
        // The next line of each side.
        var (old, new) = (0, 0)
        func line(_ side: CodeDiff.Side, _ index: Int, _ number: CodeLine.Number, _ change: CodeLine.Change) {
            rows.append(
                .line(
                    CodeLine(
                        runs: side.code.lines[index], number: number, change: change,
                        changedParts: side.marks[index] ?? [])))
        }
        for (index, block) in diff.blocks.enumerated() {
            switch block {
            case .same(let oldNumber, let newNumber, let lines):
                let (head, tail) =
                    folding?.shown(
                        lines, at: newNumber, first: index == 0, last: index == diff.blocks.count - 1) ?? (lines, 0)
                func same(_ range: Range<Int>) {
                    for i in range { line(diff.new, new + i, .pair(old: oldNumber + i, new: newNumber + i), .none) }
                }
                same(0..<head)
                if head + tail < lines { rows.append(.gap(lines: lines - head - tail, fold: newNumber)) }
                same(lines - tail..<lines)
                new += lines
            case .changed(let oldNumber, let removed, let newNumber, let added):
                for i in 0..<removed { line(diff.old, old + i, .pair(old: oldNumber + i, new: nil), .removed) }
                for i in 0..<added { line(diff.new, new + i, .pair(old: nil, new: newNumber + i), .added) }
                old += removed
                new += added
            case .gap(let lines): rows.append(.gap(lines: lines))
            }
        }
        return rows
    }

    /// A file review's diff: a whole file's lines with their old and new numbers, or each replacement's removed then
    /// added lines, unnumbered.
    public static func diff(_ diff: FileDiff.Diff) -> [CodeRow] {
        switch diff {
        case .files(let diff): return rows(diff)
        case .hunks(let hunks):
            return hunks.enumerated().flatMap { index, hunk in
                let separator: [CodeRow] = index == 0 ? [] : [.gap(lines: 0)]
                return separator
                    + hunk.removed.lines.map { .line(CodeLine(runs: $0, number: nil, change: .removed)) }
                    + hunk.added.lines.map { .line(CodeLine(runs: $0, number: nil, change: .added)) }
            }
        }
    }
}

extension CodeRow {
    /// A diff's rows as a patch: each line after its marker, lines left out as `⋯`.
    public static func patch(_ rows: [CodeRow]) -> String {
        rows.compactMap { row in
            switch row {
            case .gap, .omitted: return "⋯"
            case .blank: return nil
            case .line(let line):
                let text = line.runs.map(\.text).joined()
                switch line.change {
                case .none: return " " + text
                case .added: return "+" + text
                case .removed: return "-" + text
                }
            }
        }
        .joined(separator: "\n")
    }
}

public struct CodeLine: Sendable, Hashable {
    /// A line's number: in one text, or a diff's old and new (nil on the side that lacks it).
    public enum Number: Sendable, Hashable {
        case one(Int)
        case pair(old: Int?, new: Int?)
    }

    public enum Change: Sendable, Hashable {
        case none, added, removed
    }

    public let runs: [CodeRun]
    public let number: Number?
    public let change: Change
    /// The parts of a changed line that differ from the one in its place, in UTF-16 units; empty when it's changed whole.
    public let changedParts: [Range<Int>]

    public init(runs: [CodeRun], number: Number?, change: Change, changedParts: [Range<Int>] = []) {
        self.runs = runs
        self.number = number
        self.change = change
        self.changedParts = changedParts
    }
}
