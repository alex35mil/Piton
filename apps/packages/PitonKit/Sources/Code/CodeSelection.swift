import Foundation

/// A place in code's rows: before a character of a line, counted in UTF-16 units. A row that isn't a line has only 0.
public struct CodePosition: Sendable, Hashable, Comparable {
    public var row: Int
    public var offset: Int

    public init(row: Int, offset: Int) {
        self.row = row
        self.offset = offset
    }

    public static func < (a: CodePosition, b: CodePosition) -> Bool {
        (a.row, a.offset) < (b.row, b.offset)
    }
}

/// A stretch of code's text, from `start` to `end`.
public struct CodeSelection: Sendable, Hashable {
    public let start: CodePosition
    public let end: CodePosition

    /// Between two places, in either order.
    public init(_ a: CodePosition, _ b: CodePosition) {
        start = min(a, b)
        end = max(a, b)
    }

    public var isEmpty: Bool { start == end }

    /// From the first of both to the last: a selection by words or lines grows by whole ones.
    public func union(_ other: CodeSelection) -> CodeSelection {
        CodeSelection(min(start, other.start), max(end, other.end))
    }

    /// The part of `row`, `length` units long, that's in it; nil when none of the row is. `toEnd`: it goes on into the next row.
    public func part(of row: Int, length: Int) -> (range: Range<Int>, toEnd: Bool)? {
        guard !isEmpty, start.row <= row, row <= end.row else { return nil }
        let from = row == start.row ? min(start.offset, length) : 0
        let to = row == end.row ? min(end.offset, length) : length
        let toEnd = row < end.row
        guard from < to || toEnd else { return nil }
        return (from..<max(from, to), toEnd)
    }

    /// Its text as a copy gives it: only the code, without folds, blank rows, numbers, or markers.
    public func text(in rows: [CodeRow]) -> String {
        (start.row...end.row).compactMap { row -> String? in
            guard rows.indices.contains(row), let text = rows[row].text else { return nil }
            guard let (range, _) = part(of: row, length: text.utf16.count) else { return row == end.row ? "" : nil }
            return (text as NSString).substring(with: NSRange(range))
        }.joined(separator: "\n")
    }

    /// Everything.
    public static func all(_ rows: [CodeRow]) -> CodeSelection {
        CodeSelection(
            CodePosition(row: 0, offset: 0),
            CodePosition(row: max(rows.count - 1, 0), offset: rows.last?.text?.utf16.count ?? 0))
    }

    /// The row whole, into the next one: what a third click takes.
    public static func row(_ row: Int, in rows: [CodeRow]) -> CodeSelection {
        let start = CodePosition(row: row, offset: 0)
        guard row + 1 < rows.count else {
            return CodeSelection(start, CodePosition(row: row, offset: rows[row].text?.utf16.count ?? 0))
        }
        return CodeSelection(start, CodePosition(row: row + 1, offset: 0))
    }

    /// The word at `position`: a name or a number, a stretch of spaces, or one other character.
    public static func word(at position: CodePosition, in rows: [CodeRow]) -> CodeSelection {
        guard rows.indices.contains(position.row), let text = rows[position.row].text, !text.isEmpty else {
            return CodeSelection(position, position)
        }
        enum Kind { case word, space, other }
        func kind(_ character: Character) -> Kind {
            if character.isLetter || character.isNumber || character == "_" { return .word }
            return character.isWhitespace ? .space : .other
        }
        // The character at the place, the last one past the line's end.
        var at = text.startIndex
        for index in text.indices where index.utf16Offset(in: text) <= position.offset { at = index }
        let own = kind(text[at])
        var (from, to) = (at, text.index(after: at))
        if own != .other {
            while from > text.startIndex, kind(text[text.index(before: from)]) == own {
                from = text.index(before: from)
            }
            while to < text.endIndex, kind(text[to]) == own { to = text.index(after: to) }
        }
        return CodeSelection(
            CodePosition(row: position.row, offset: from.utf16Offset(in: text)),
            CodePosition(row: position.row, offset: to.utf16Offset(in: text)))
    }
}

extension CodeRow {
    /// A line's text; nil for a row that has none.
    public var text: String? {
        switch self {
        case .line(let line): line.runs.map(\.text).joined()
        case .gap, .omitted, .blank: nil
        }
    }
}
