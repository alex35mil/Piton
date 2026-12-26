import CoreText
import PitonKit
import SwiftUI

/// A column of code (a file, an inline diff, one side of a diff), laid out line by line only as it's drawn: its height and
/// each row's place come from the rows' kinds (`CodeRowMap`), and a line's glyphs are laid out when it comes into view.
/// Opening and scrolling cost what shows, whatever the length. Lines never wrap.
///
/// Its coordinates start at the first row's top and the column's leading edge, y down.
@MainActor
final class CodeColumn {
    let rows: [CodeRow]
    let style: CodeStyle
    let map: CodeRowMap
    private let gutter: CodeGutter
    /// Room after the longest line.
    private let inset: CGFloat
    /// As wide as the longest line known: only the likeliest ones are measured up front, so a wider one that comes into
    /// view widens it.
    private(set) var width: CGFloat = 0
    /// The rows laid out, near what shows.
    private var laidOut: [Int: Row] = [:]

    private struct Row {
        /// The code, or a fold's note; nil for a blank row.
        let line: CTLine?
        let mark: CodeLineMark
        let gutter: [(line: CTLine, x: CGFloat)]
    }

    /// How many rows stay laid out: several screens.
    private static let kept = 600
    /// How many of the longest lines are measured up front.
    private static let measured = 16

    init(_ rows: [CodeRow], style: CodeStyle, inset: CGFloat) {
        self.rows = rows
        self.style = style
        self.inset = inset
        map = CodeRowMap(rows, line: style.lineHeight, fold: style.foldBar, spacing: style.lineSpacing)
        gutter = CodeGutter(rows, style: style, inset: inset)
        width = gutter.code + inset
        for index in Self.longest(rows) {
            guard let line = line(index) else { continue }
            width = max(width, gutter.code + Self.width(line) + inset)
        }
    }

    var height: CGFloat { map.height }

    /// The rows likely to be widest, by their text's bytes, which are known without reading it; a tab at a line's start
    /// takes the room of several.
    private static func longest(_ rows: [CodeRow]) -> [Int] {
        var longest: [(row: Int, size: Int)] = []
        for (index, row) in rows.enumerated() {
            guard case .line(let line) = row else { continue }
            let tabs = line.runs.first?.text.utf8.prefix { $0 == UInt8(ascii: "\t") }.count ?? 0
            let size = line.runs.reduce(tabs * (CodeStyle.tabColumns - 1)) { $0 + $1.text.utf8.count }
            if longest.count == measured, let least = longest.last, size <= least.size { continue }
            let place = longest.firstIndex { $0.size < size } ?? longest.count
            longest.insert((index, size), at: place)
            if longest.count > measured { longest.removeLast() }
        }
        return longest.map(\.row)
    }

    // MARK: Lines

    private func row(_ index: Int) -> Row {
        if let row = laidOut[index] { return row }
        let mark = CodeLineMark(rows[index], gutter: gutter, style: style)
        let made = Row(
            line: line(index), mark: mark,
            gutter: mark.gutter.map { text, trailing in
                let line = CTLineCreateWithAttributedString(text)
                return (line, trailing - Self.width(line))
            })
        if laidOut.count >= Self.kept {
            laidOut = laidOut.filter { abs($0.key - index) < Self.kept / 3 }
        }
        laidOut[index] = made
        return made
    }

    private func line(_ index: Int) -> CTLine? {
        let text = NSMutableAttributedString()
        switch rows[index] {
        case .line(let line):
            for run in line.runs {
                text.append(
                    NSAttributedString(
                        string: run.text,
                        attributes: [.foregroundColor: run.meaning.flatMap { style.syntax[$0] } ?? style.text]))
            }
        case .gap, .omitted:
            text.append(NSAttributedString(string: rows[index].note, attributes: [.foregroundColor: style.foldText]))
        case .blank: return nil
        }
        text.addAttributes(
            [.font: style.font, .paragraphStyle: style.tabs], range: NSRange(location: 0, length: text.length))
        return CTLineCreateWithAttributedString(text)
    }

    private static func width(_ line: CTLine) -> CGFloat {
        CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
    }

    // MARK: Drawing

    /// Draws the rows in `area` (in the context's coordinates), the column's origin at `origin`. `selection` is drawn
    /// behind the text, in `color`.
    func draw(
        in context: CGContext, area: CGRect, origin: CGPoint, selection: (CodeSelection, color: CGColor)? = nil
    ) {
        context.saveGState()
        context.clip(to: area)
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        for index in map.rows(from: area.minY - origin.y, to: area.maxY - origin.y) {
            let row = row(index)
            let (textTop, next) = (map.top(of: index), map.top(of: index + 1))
            let top = origin.y + textTop
            let place = CodeLineMark.Place(
                row: CGRect(x: area.minX, y: top, width: area.width, height: next - textTop),
                top: top, height: height(of: index), textTop: textTop)
            row.mark.drawBackdrop(at: place, in: context) { part in
                let from = origin.x + x(of: part.lowerBound, in: row)
                let to = origin.x + x(of: part.upperBound, in: row)
                return [CGRect(x: from, y: top, width: max(to - from, 0), height: place.height)]
            }
            if let (selection, color) = selection, let text = rows[index].text,
                let (part, toEnd) = selection.part(of: index, length: text.utf16.count)
            {
                let from = origin.x + x(of: part.lowerBound, in: row)
                let to = toEnd ? area.maxX : origin.x + x(of: part.upperBound, in: row)
                context.setFillColor(color)
                context.fill(CGRect(x: from, y: top, width: max(to - from, 0), height: next - textTop))
            }
            // As TextKit sets them (`CodeText`).
            let below =
                switch rows[index] {
                case .line, .blank: style.descent
                case .gap, .omitted: style.foldNoteRise
                }
            let baseline = top + place.height - below
            for (number, x) in row.gutter {
                context.textPosition = CGPoint(x: origin.x + x, y: baseline)
                CTLineDraw(number, context)
            }
            if let line = row.line {
                context.textPosition = CGPoint(x: origin.x + gutter.code, y: baseline)
                CTLineDraw(line, context)
                width = max(width, gutter.code + Self.width(line) + inset)
            }
        }
        context.restoreGState()
    }

    private func height(of row: Int) -> CGFloat {
        switch rows[row] {
        case .line, .blank: style.lineHeight
        case .gap, .omitted: style.foldBar
        }
    }

    private func x(of offset: Int, in row: Row) -> CGFloat {
        gutter.code + (row.line.map { CTLineGetOffsetForStringIndex($0, offset, nil) } ?? 0)
    }

    // MARK: Places

    /// Where what `old` had at `top` is now, after a fold opened or the theme changed: the rows above it are the same
    /// ones, or else the first line that's still here stays where it was.
    func place(of top: CGFloat, from old: CodeColumn) -> CGFloat {
        guard top > 0, let first = old.map.row(at: top) else { return top }
        if rows.prefix(first) == old.rows.prefix(first) {
            return map.top(of: min(first, rows.count)) + top - old.map.top(of: first)
        }
        struct Key: Hashable {
            let number: CodeLine.Number
            let change: CodeLine.Change
        }
        func key(_ row: CodeRow) -> Key? {
            guard case .line(let line) = row, let number = line.number else { return nil }
            return Key(number: number, change: line.change)
        }
        var here: [Key: Int] = [:]
        for (index, row) in rows.enumerated() { if let key = key(row) { here[key] = index } }
        for index in first..<old.rows.count {
            if let key = key(old.rows[index]), let now = here[key] {
                return top + map.top(of: now) - old.map.top(of: index)
            }
        }
        return top
    }

    /// The fold at `y` that can be opened.
    func fold(at y: CGFloat) -> Int? {
        guard y >= 0, y <= height, let row = map.row(at: y), case .gap(_, let fold) = rows[row] else { return nil }
        return fold
    }

    /// The place in the text nearest to `point`.
    func position(at point: CGPoint) -> CodePosition {
        guard let index = map.row(at: point.y) else { return CodePosition(row: 0, offset: 0) }
        if point.y < 0 { return CodePosition(row: 0, offset: 0) }
        if point.y > height { return end }
        guard let text = rows[index].text, let line = row(index).line else {
            return CodePosition(row: index, offset: 0)
        }
        let offset = CTLineGetStringIndexForPosition(line, CGPoint(x: point.x - gutter.code, y: 0))
        return CodePosition(row: index, offset: min(max(offset, 0), text.utf16.count))
    }

    /// The text's end.
    var end: CodePosition { CodeSelection.all(rows).end }

    /// Where the character at `position` starts: no width, as tall as its line.
    func caret(at position: CodePosition) -> CGRect {
        guard rows.indices.contains(position.row) else { return .zero }
        return CGRect(
            x: x(of: position.offset, in: row(position.row)), y: map.top(of: position.row), width: 0,
            height: height(of: position.row))
    }

    /// The boxes that cover `selection`: its first row, the rows between, and its last; `edge` is where a row selected to
    /// its end reaches.
    func boxes(of selection: CodeSelection, edge: CGFloat) -> [CGRect] {
        let (from, to) = (caret(at: selection.start), caret(at: selection.end))
        guard selection.start.row < selection.end.row else {
            return [CGRect(x: from.minX, y: from.minY, width: to.minX - from.minX, height: from.height)]
        }
        let below = map.top(of: selection.start.row + 1)
        return [
            CGRect(x: from.minX, y: from.minY, width: max(edge - from.minX, 0), height: below - from.minY),
            CGRect(x: gutter.code, y: below, width: max(edge - gutter.code, 0), height: to.minY - below),
            CGRect(x: gutter.code, y: to.minY, width: to.minX - gutter.code, height: to.height),
        ].filter { $0.height > 0 }
    }

    // MARK: As one string

    /// Where each row's text starts in all of it as one string, a newline after every row: what the system's text
    /// interfaces (VoiceOver, iOS's selection) count in. Made when one first asks.
    private(set) lazy var starts: [Int] = {
        var starts = [0]
        starts.reserveCapacity(rows.count + 1)
        for row in rows { starts.append(starts[starts.count - 1] + (row.text?.utf16.count ?? 0) + 1) }
        return starts
    }()

    /// The whole string's length.
    var length: Int { max(starts[rows.count] - 1, 0) }

    func index(of position: CodePosition) -> Int {
        guard rows.indices.contains(position.row) else { return 0 }
        return min(starts[position.row] + position.offset, length)
    }

    func position(of index: Int) -> CodePosition {
        guard !rows.isEmpty else { return CodePosition(row: 0, offset: 0) }
        let index = min(max(index, 0), length)
        var (low, high) = (0, rows.count - 1)
        while low < high {
            let middle = (low + high + 1) / 2
            if starts[middle] <= index { low = middle } else { high = middle - 1 }
        }
        return CodePosition(row: low, offset: index - starts[low])
    }

    func string(in selection: CodeSelection) -> String {
        (selection.start.row...selection.end.row).map { row in
            guard rows.indices.contains(row), let text = rows[row].text,
                let (range, _) = selection.part(of: row, length: text.utf16.count)
            else { return "" }
            return (text as NSString).substring(with: NSRange(range))
        }.joined(separator: "\n")
    }
}
