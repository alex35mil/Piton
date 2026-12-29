import CoreText
import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// The theme's look for code in a native text view, built once per theme and size: the code font, each meaning's color,
/// the gutters' and markers' colors, and the diff bands.
struct CodeStyle: Equatable {
    let theme: Theme
    let typography: Typography
    let size: TextSize
    let font: PlatformFont
    let text: PlatformColor
    let dim: PlatformColor
    let added: PlatformColor
    let removed: PlatformColor
    let addedBand: CGColor
    let removedBand: CGColor
    /// Over the bands, behind the parts of a changed line that differ, and their corners.
    let addedPart: CGColor
    let removedPart: CGColor
    let partRadius: CGFloat
    /// A fold's bar and the lines along it, its label, and the hatch where a side-by-side diff has no line.
    let foldFill: CGColor
    let foldEdge: CGColor
    let foldEdgeWidth: CGFloat
    let foldText: PlatformColor
    let hatch: CGColor
    let syntax: [CodeMeaning: PlatformColor]
    /// Room between lines: the conversation's line spacing, as a `Text` of lines had it.
    let lineSpacing: CGFloat
    /// Room between the gutter's columns and the code.
    let columnGap: CGFloat
    /// One digit of the code font: a gutter holds its widest number.
    let digit: CGFloat
    /// Every line's height: fixed, so a block's height is known from its line count before it's laid out.
    let lineHeight: CGFloat
    /// Tab stops every `tabColumns` characters.
    let tabs: CTParagraphStyle
    static let tabColumns = 4

    @MainActor
    init(theme: Theme, typography: Typography, size: TextSize) {
        self.theme = theme
        self.typography = typography
        self.size = size
        font = typography.platformData(size)
        text = theme.platformColor("color.text.primary")
        dim = theme.platformColor("color.text.tertiary")
        added = theme.platformColor("color.success.fg")
        removed = theme.platformColor("color.danger.fg")
        addedBand = theme.resolvedColor("color.success.fg").copy(alpha: 0.12) ?? .init(gray: 0, alpha: 0)
        removedBand = theme.resolvedColor("color.danger.fg").copy(alpha: 0.12) ?? .init(gray: 0, alpha: 0)
        addedPart = theme.resolvedColor("color.success.fg").copy(alpha: 0.28) ?? .init(gray: 0, alpha: 0)
        removedPart = theme.resolvedColor("color.danger.fg").copy(alpha: 0.28) ?? .init(gray: 0, alpha: 0)
        partRadius = theme.corner(.s) / 2
        // A tint of the text's color, so the bar reads on any surface the code is on.
        foldFill = theme.resolvedColor("color.text.primary").copy(alpha: 0.07) ?? .init(gray: 0, alpha: 0)
        foldEdge = theme.resolvedColor("color.border")
        foldEdgeWidth = theme.borderWidth
        foldText = theme.platformColor("color.text.secondary")
        hatch = theme.resolvedColor("color.border")
        syntax = Dictionary(
            uniqueKeysWithValues: CodeMeaning.allCases.map { ($0, theme.platformColor("color.syntax.\($0.rawValue)")) })
        lineSpacing = theme.lineSpacing
        columnGap = theme.space.s
        digit = ceil(("0" as NSString).size(withAttributes: [.font: font]).width)
        lineHeight = ceil(font.ascender - font.descender + font.leading)
        let blank = String(repeating: " ", count: Self.tabColumns) as NSString
        var interval = blank.size(withAttributes: [.font: font]).width
        var stops = [] as CFArray
        tabs = withUnsafeBytes(of: &interval) { interval in
            withUnsafeBytes(of: &stops) { stops in
                let settings = [
                    CTParagraphStyleSetting(
                        spec: .defaultTabInterval, valueSize: interval.count, value: interval.baseAddress!),
                    CTParagraphStyleSetting(spec: .tabStops, valueSize: stops.count, value: stops.baseAddress!),
                ]
                return CTParagraphStyleCreate(settings, settings.count)
            }
        }
    }

    /// A fold's height: more than a line's, so it breaks the code's rhythm.
    var foldHeight: CGFloat { ceil(lineHeight * 1.7) }

    /// The room below a line's baseline, in whole points as TextKit sets it.
    var descent: CGFloat { (-font.descender).rounded() }

    /// How tall TextKit draws a fold's bar: its note is raised to the middle, which takes the descent off the height. What
    /// draws without TextKit (`CodeColumn`) gives a fold the same.
    var foldBar: CGFloat { foldHeight - descent }
    /// How far a fold's note is raised from its bar's bottom.
    var foldNoteRise: CGFloat { (foldHeight - lineHeight + lineSpacing) / 2 }

    /// The height of `lines` lines of code, laid out (`CodeText` gives every line this height and spacing).
    func height(lines: Int) -> CGFloat {
        CGFloat(lines) * lineHeight + CGFloat(max(lines - 1, 0)) * lineSpacing
    }

    static func == (a: CodeStyle, b: CodeStyle) -> Bool {
        a.theme == b.theme && a.typography == b.typography && a.size == b.size
    }

    @MainActor private static var last: CodeStyle?

    /// The style for a theme and size, built once while they stay.
    @MainActor
    static func cached(theme: Theme, typography: Typography, size: TextSize) -> CodeStyle {
        if let last, last.theme == theme, last.typography == typography, last.size == size { return last }
        let style = CodeStyle(theme: theme, typography: typography, size: size)
        last = style
        return style
    }
}

/// Code rows (`CodeRow`) as text for one native text view that doesn't wrap unless `wraps` says: each line a paragraph, its gutter (line
/// numbers, a diff's marker) and its band drawn beside it (`CodeLineMark`), so a selection and a copy have only the code;
/// a gap ("⋯ 12 unchanged lines") is a bar across the code, and a side-by-side diff's missing line a hatched row; a copy
/// leaves both out. Pieces of 100 lines, so a file builds once and a
/// change rebuilds from where it starts.
struct CodeText: TextSource {
    let rows: [CodeRow]
    let style: CodeStyle
    /// Room before the gutter.
    let inset: CGFloat
    /// The least width it takes: the view it scrolls in, so a diff's bands reach its edge.
    let minWidth: CGFloat
    /// Room after the longest line.
    let trailing: CGFloat
    /// Room above the first line and below the last, inside the scrolled text.
    var vertical: CGFloat = 0

    /// Whether a line longer than the view goes on under its start.
    var wraps = false

    /// Words break between them as they wrap, and a quote of them isn't code.
    var kind = MarkdownCode.Kind.code

    /// What a quote of it says it is.
    var language: String?

    static let chunk = 100

    func pieces(width: CGFloat) -> [TextPiece] {
        let gutter = CodeGutter(rows, style: style, inset: inset)
        let count = rows.count
        return stride(from: 0, to: count, by: Self.chunk).map { start in
            let end = min(start + Self.chunk, count)
            let slice = Array(rows[start..<end])
            let key = Key(
                start: start, rows: slice, last: end == count, gutter: gutter, breaks: breaks, kind: kind,
                language: language)
            return TextPiece(key: key) { [style, breaks, kind, language] in
                let output = NSMutableAttributedString()
                for (offset, row) in slice.enumerated() {
                    Self.append(
                        row, last: start + offset == count - 1, gutter: gutter, breaks: breaks, style: style,
                        to: output)
                }
                switch kind {
                case .code:
                    output.addAttribute(
                        .pitonCode, value: language ?? "", range: NSRange(location: 0, length: output.length))
                case .text: break
                }
                return output
            }
        }
    }

    private var breaks: NSLineBreakMode {
        switch (wraps, kind) {
        case (false, _): .byClipping
        case (true, .code): .byCharWrapping
        case (true, .text): .byWordWrapping
        }
    }

    private struct Key: Hashable {
        let start: Int
        let rows: [CodeRow]
        let last: Bool
        let gutter: CodeGutter
        let breaks: NSLineBreakMode
        let kind: MarkdownCode.Kind
        let language: String?
    }

    private static func append(
        _ row: CodeRow, last: Bool, gutter: CodeGutter, breaks: NSLineBreakMode, style: CodeStyle,
        to output: NSMutableAttributedString
    ) {
        let paragraph = NSMutableParagraphStyle()
        paragraph.firstLineHeadIndent = gutter.code
        paragraph.headIndent = gutter.code
        paragraph.lineBreakMode = breaks
        paragraph.minimumLineHeight = style.lineHeight
        paragraph.maximumLineHeight = style.lineHeight
        let start = output.length
        switch row {
        case .line(let line):
            paragraph.paragraphSpacing = last ? 0 : style.lineSpacing
            for run in line.runs {
                output.append(
                    NSAttributedString(
                        string: run.text,
                        attributes: [
                            .font: style.font, .foregroundColor: run.meaning.flatMap { style.syntax[$0] } ?? style.text,
                        ]))
            }
            // An empty line keeps its height: a paragraph needs a character for its line.
            if line.runs.allSatisfy(\.text.isEmpty) {
                output.append(NSAttributedString(string: " ", attributes: [.font: style.font, .pitonCopy: ""]))
            }
            if !last { output.append(NSAttributedString(string: "\n", attributes: [.font: style.font])) }
        case .blank:
            // A line's height, with nothing to copy.
            paragraph.paragraphSpacing = last ? 0 : style.lineSpacing
            output.append(
                NSAttributedString(
                    string: last ? " " : " \n", attributes: [.font: style.font, .pitonCopy: ""]))
        case .gap, .omitted:
            paragraph.minimumLineHeight = style.foldHeight
            paragraph.maximumLineHeight = style.foldHeight
            // Below the bar, as below a line: the room above it is the line before's.
            paragraph.paragraphSpacing = last ? 0 : style.lineSpacing
            // TextKit puts a taller line's room above its text: half of it goes below.
            output.append(
                NSAttributedString(
                    string: row.note + (last ? "" : "\n"),
                    attributes: [
                        .font: style.font, .foregroundColor: style.foldText, .pitonCopy: "",
                        .baselineOffset: style.foldNoteRise,
                    ]))
        }
        output.addAttribute(
            .pitonCodeLine, value: CodeLineMark(row, gutter: gutter, style: style), toCharacterAt: start)
        output.addAttribute(
            .paragraphStyle, value: paragraph, range: NSRange(location: start, length: output.length - start))
    }

}

/// Where the gutter's columns end and the code starts, from the leading edge.
struct CodeGutter: Hashable {
    var old: CGFloat?
    var new: CGFloat?
    var marker: CGFloat?
    var code: CGFloat

    /// Room for `rows`' numbers and markers, after `inset`.
    init(_ rows: [CodeRow], style: CodeStyle, inset: CGFloat) {
        // The largest number of each column; nil without the column.
        var (largestOld, largestNew): (Int?, Int?) = (nil, nil)
        var markers = false
        for case .line(let line) in rows {
            switch line.number {
            case .one(let value): largestOld = max(largestOld ?? 0, value)
            case .pair(let o, let n):
                largestOld = max(largestOld ?? 0, o ?? 0)
                largestNew = max(largestNew ?? 0, n ?? 0)
            case nil: break
            }
            switch line.change {
            case .none: break
            case .added, .removed: markers = true
            }
        }
        var x = inset
        if let largestOld {
            x += CGFloat(String(largestOld).count) * style.digit
            old = x
            x += style.columnGap
        }
        if let largestNew {
            x += CGFloat(String(largestNew).count) * style.digit
            new = x
            x += style.columnGap
        }
        if markers {
            x += style.digit
            marker = x
            x += style.columnGap
        }
        code = x
    }
}

extension CodeRow {
    /// What the row says of the lines it stands for.
    var note: String {
        switch self {
        case .gap(let lines, _): lines > 0 ? "⋯ \(lines) unchanged \(lines == 1 ? "line" : "lines")" : "⋯"
        case .omitted(let lines): "⋯ \(lines) more \(lines == 1 ? "line" : "lines")"
        case .line, .blank: ""
        }
    }
}

extension CodeLineMark {
    /// What's drawn beside and behind `row`.
    convenience init(_ row: CodeRow, gutter columns: CodeGutter, style: CodeStyle) {
        switch row {
        case .blank: self.init(gutter: [], backdrop: .hatch(style.hatch))
        case .gap, .omitted:
            self.init(
                gutter: [], backdrop: .fold(style.foldFill, edge: style.foldEdge, width: style.foldEdgeWidth))
        case .line(let line):
            var gutter: [(text: NSAttributedString, trailing: CGFloat)] = []
            func text(_ string: String, _ color: PlatformColor) -> NSAttributedString {
                NSAttributedString(string: string, attributes: [.font: style.font, .foregroundColor: color])
            }
            switch line.number {
            case .one(let value):
                if let old = columns.old { gutter.append((text(String(value), style.dim), old)) }
            case .pair(let o, let n):
                if let old = columns.old, let o { gutter.append((text(String(o), style.dim), old)) }
                if let new = columns.new, let n { gutter.append((text(String(n), style.dim), new)) }
            case nil: break
            }
            let backdrop: Backdrop?
            switch line.change {
            case .none: backdrop = nil
            case .added:
                backdrop = .band(
                    style.addedBand, parts: line.changedParts, strong: style.addedPart, radius: style.partRadius)
                if let marker = columns.marker { gutter.append((text("+", style.added), marker)) }
            case .removed:
                backdrop = .band(
                    style.removedBand, parts: line.changedParts, strong: style.removedPart, radius: style.partRadius)
                if let marker = columns.marker { gutter.append((text("-", style.removed), marker)) }
            }
            self.init(gutter: gutter, backdrop: backdrop)
        }
    }
}
