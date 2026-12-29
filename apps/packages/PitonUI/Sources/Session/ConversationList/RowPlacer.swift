import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Lays out a row's tree: each part's height at a width, and where it goes. Text is measured without a view
/// (`TextMeasurer`), each part's kept per row so a growing message lays out only its changed pieces.
@MainActor
final class RowPlacer {
    let style: RowStyle
    private var measurers: [String: AnyObject] = [:]
    /// The row the parts belong to: its measurers are its own.
    private var row = ""
    /// The messages with something to fold, as the row's parts are placed.
    private var folds: [PlacedFold] = []
    /// A line of a message's body text (`textLine`), once measured.
    private var messageLine: CGFloat?

    init(style: RowStyle) {
        self.style = style
    }

    /// `node`'s height at `width`, its parts placed from the row's top-left, and the messages in it that fold.
    func place(_ node: RowNode, row: String, width: CGFloat) -> (
        height: CGFloat, parts: [PlacedPart], folds: [PlacedFold]
    ) {
        self.row = row
        folds = []
        var parts: [PlacedPart] = []
        let height = place(node, at: CGPoint.zero, width: max(width, 1), into: &parts)
        return (height, parts, folds)
    }

    /// Lets go of the measurers of rows not in `rows`.
    func prune(keeping rows: Set<String>) {
        measurers = measurers.filter { key, _ in rows.contains(where: { key.hasPrefix($0 + "|") }) }
    }

    @discardableResult
    private func place(_ node: RowNode, at origin: CGPoint, width: CGFloat, into parts: inout [PlacedPart]) -> CGFloat {
        switch node {
        case .text(let id, let text):
            let height = measure(text, id: id, width: width)
            parts.append(.text(id, text, CGRect(x: origin.x, y: origin.y, width: width, height: height)))
            return height
        case .message(let id, let text, let folding):
            return placeMessage(id, text, folding, at: origin, width: width, into: &parts)
        case .line(let id, let items, let tap, let tooltip):
            let placed = placeLine(items, width: width)
            let frame = CGRect(x: origin.x, y: origin.y, width: width, height: placed.height)
            let shifted = placed.items.map { ($0.item, $0.frame.offsetBy(dx: origin.x, dy: origin.y)) }
            let placedTap = tap.map { tap in
                PlacedTap(
                    frame: CGRect(
                        x: frame.minX - tap.leading, y: frame.minY - tap.top,
                        width: frame.width + tap.leading + tap.trailing,
                        height: frame.height + tap.top + tap.bottom),
                    action: tap.action)
            }
            parts.append(.line(id, shifted, frame, tap: placedTap, tooltip: tooltip))
            return placed.height
        case .stack(let nodes, let spacing):
            var y = origin.y
            for (index, child) in nodes.enumerated() {
                if index > 0 { y += spacing }
                y += place(child, at: CGPoint(x: origin.x, y: y), width: width, into: &parts)
            }
            return y - origin.y
        case .inset(let child, let top, let leading, let bottom, let trailing):
            let inner = max(width - leading - trailing, 1)
            let height = place(
                child, at: CGPoint(x: origin.x + leading, y: origin.y + top), width: inner, into: &parts)
            return top + height + bottom
        case .trailing(let child, let share):
            let inner = max((width * share).rounded(), 1)
            return place(child, at: CGPoint(x: origin.x + width - inner, y: origin.y), width: inner, into: &parts)
        case .card(let id, let look, let padding, let child):
            let index = parts.count
            parts.append(.gapMarker)
            let inner = max(width - padding * 2, 1)
            let first = parts.count
            let height = place(
                child, at: CGPoint(x: origin.x + padding, y: origin.y + padding), width: inner, into: &parts)
            let frame = CGRect(x: origin.x, y: origin.y, width: width, height: height + padding * 2)
            // The marker sits on the heading: the card's first line, or its first line of text.
            let heading =
                parts[first...].first.flatMap { part -> CGFloat? in
                    if case .line(_, _, let rect, _, _) = part { return rect.midY }
                    return nil
                } ?? (origin.y + padding + style.space.l / 2)
            let marker = look.marker.map { _ in
                CGRect(x: origin.x, y: heading - style.space.l / 2, width: style.markerWidth, height: style.space.l)
            }
            parts[index] = .card(id, look, frame, marker: marker)
            return frame.height
        case .box(let id, let padding, let child):
            let index = parts.count
            parts.append(.gapMarker)
            let inner = max(width - padding * 2, 1)
            let height = place(
                child, at: CGPoint(x: origin.x + padding, y: origin.y + padding), width: inner, into: &parts)
            let frame = CGRect(x: origin.x, y: origin.y, width: width, height: height + padding * 2)
            parts[index] = .box(id, frame)
            return frame.height
        case .scroll(let id, let maximum, let child):
            var inner: [PlacedPart] = []
            let content = place(child, at: .zero, width: width, into: &inner)
            let height = min(content, max(maximum, 1))
            parts.append(
                .scroll(id, CGRect(x: origin.x, y: origin.y, width: width, height: height), content: content, inner))
            return height
        case .images(let id, let images):
            let height = ImageStripMeasure.height(style)
            parts.append(.images(id, images, CGRect(x: origin.x, y: origin.y, width: width, height: height)))
            return height
        case .rule(let id, let color, let center, let tooltip):
            guard let center else {
                parts.append(
                    .rule(id, color, CGRect(x: origin.x, y: origin.y, width: width, height: style.borderWidth)))
                return style.borderWidth
            }
            let placed = placeLine(center, width: width)
            let itemsWidth = (placed.items.map(\.frame.maxX).max() ?? 0)
            let gap = style.space.s + 2
            let side = max((width - itemsWidth - gap * 2) / 2, 0)
            let mid = origin.y + placed.height / 2
            parts.append(.rule("\(id).l", color, CGRect(x: origin.x, y: mid, width: side, height: style.borderWidth)))
            let x = origin.x + side + gap
            parts.append(
                .line(
                    id, placed.items.map { ($0.item, $0.frame.offsetBy(dx: x, dy: origin.y)) },
                    CGRect(x: x, y: origin.y, width: itemsWidth, height: placed.height), tap: nil, tooltip: nil))
            parts.append(
                .rule(
                    "\(id).r", color,
                    CGRect(x: x + itemsWidth + gap, y: mid, width: side, height: style.borderWidth)))
            if let tooltip {
                parts.append(
                    .tooltip(
                        "\(id).tip", tooltip, CGRect(x: origin.x, y: origin.y, width: width, height: placed.height)))
            }
            return placed.height
        case .bar(let id, let color, let inset, let child):
            let height = place(
                child, at: CGPoint(x: origin.x + inset, y: origin.y), width: max(width - inset, 1), into: &parts)
            parts.append(.bar(id, color, CGRect(x: origin.x, y: origin.y, width: style.markerWidth, height: height)))
            return height
        case .button(let id, let title, let role, let action):
            let size = OutlineButtonMeasure.size(title, style: style)
            parts.append(
                .button(
                    id, title: title, role: role, action: action,
                    CGRect(x: origin.x, y: origin.y, width: size.width, height: size.height)))
            return size.height
        case .gap(let height):
            return height
        }
    }

    // MARK: Text

    /// A message's text, with the control that opens and folds it when it's long. How long it is counts its code folded, so
    /// opening a block never folds the message around it.
    private func placeMessage(
        _ id: String, _ text: MarkdownText, _ folding: MessageFolding, at origin: CGPoint, width: CGFloat,
        into parts: inout [PlacedPart]
    ) -> CGFloat {
        let look = CodeBlockLook.cached(theme: style.theme, typography: style.typography)
        let height = measure(.markdown(text), id: id, width: width)
        let opened = folding.codes.filter { folding.fold.openCode.contains($0.code) }.reduce(CGFloat(0)) {
            $0 + look.height($1, width: width, fold: CodeFold(isOpen: true, toggle: {}))
                - look.height($1, width: width, fold: CodeFold(isOpen: false, toggle: {}))
        }
        let line = textLine(like: text)
        let isLong = height - opened > line * CGFloat(MessageFold.most)
        let shown =
            isLong && !folding.fold.isOpen
            ? measurer("\(row)|\(id)", MarkdownText.self).cut(at: line * CGFloat(MessageFold.shown)) : height
        parts.append(
            .text(id, .markdown(text), CGRect(x: origin.x, y: origin.y, width: width, height: shown)))
        var total = shown
        if isLong {
            let gap = style.space.s
            let isOpen = folding.fold.isOpen
            let control = RowNode.line(
                "\(id).fold",
                [
                    .chevron(.disclosure, expanded: isOpen, size: style.typography.points(.caption) * 0.9),
                    .label(style.line(isOpen ? "Show less" : "Show more", font: style.caption, color: style.dim)),
                ],
                tap: LineTap(
                    top: gap, leading: style.space.m, bottom: folding.reachBelow, trailing: style.space.m,
                    action: folding.toggle))
            total +=
                gap + place(control, at: CGPoint(x: origin.x, y: origin.y + shown + gap), width: width, into: &parts)
        }
        if isLong || !folding.codes.isEmpty {
            folds.append(
                PlacedFold(
                    id: id, message: folding.message, fold: folding.fold, codes: folding.codes,
                    isLong: isLong, shown: shown,
                    frame: CGRect(x: origin.x, y: origin.y, width: width, height: total)))
        }
        return total
    }

    /// How much a line adds to a message's height, as TextKit lays its body text out: not always what the font's metrics
    /// add up to.
    private func textLine(like text: MarkdownText) -> CGFloat {
        if let messageLine { return messageLine }
        func height(_ lines: String) -> CGFloat {
            let document = MarkdownDocument(lines, streaming: false, breaks: .hard)
            return TextMeasurer<MarkdownText>().height(
                MarkdownText(document: document, style: text.style, embeds: text.embeds), width: 1_000)
        }
        let line = height("a\nb") - height("a")
        messageLine = line
        return line
    }

    func measure(_ text: RowTextSource, id: String, width: CGFloat) -> CGFloat {
        let key = "\(row)|\(id)"
        switch text {
        case .markdown(let source): return measurer(key, MarkdownText.self).height(source, width: width)
        case .plain(let source): return measurer(key, PlainText.self).height(source, width: width)
        case .code(let source): return measurer(key, CodeText.self).height(source, width: width)
        }
    }

    /// How far below its own top text part `id` of `row`, placed before, has its `index`th match.
    func top(of index: Int, _ matcher: TextMatcher, in text: RowTextSource, id: String, row: String) -> CGFloat? {
        let key = "\(row)|\(id)"
        switch text {
        case .markdown(let source):
            return measurer(key, MarkdownText.self).top(of: index, matcher).map { $0 + source.vertical }
        case .plain(let source):
            return measurer(key, PlainText.self).top(of: index, matcher).map { $0 + source.vertical }
        case .code(let source): return measurer(key, CodeText.self).top(of: index, matcher).map { $0 + source.vertical }
        }
    }

    /// The `index`th match in message `id` of `row`, placed before.
    func match(_ index: Int, _ matcher: TextMatcher, id: String, row: String) -> TextMatch? {
        measurer("\(row)|\(id)", MarkdownText.self).match(index, matcher)
    }

    private func measurer<Source: TextSource>(_ key: String, _: Source.Type) -> TextMeasurer<Source> {
        if let kept = measurers[key] as? TextMeasurer<Source> { return kept }
        let made = TextMeasurer<Source>()
        measurers[key] = made
        return made
    }

    // MARK: Lines

    /// A line's items from its leading edge: fixed items at their size, a truncating one as wide as it is up to
    /// what's left, spacers sharing the rest. When they don't all fit whole, labels with a short text take it first.
    /// Items are centered on the line's first row: beside a label that wraps, an icon or a time stays with its first line.
    func placeLine(_ items: [LineItem], width: CGFloat) -> (height: CGFloat, items: [(item: LineItem, frame: CGRect)]) {
        let spacing = items.dropLast().reduce(CGFloat(0)) { $0 + Self.gap(after: $1, style: style) }
        var items = items
        var sizes = items.map { size(of: $0, width: width) }
        if sizes.reduce(spacing, { $0 + $1.width }) > width {
            for index in items.indices {
                guard case .label(_, let short?, let truncates, let lines, let middle) = items[index] else { continue }
                items[index] = .label(short, truncates: truncates, lines: lines, middle: middle)
                sizes[index] = size(of: items[index], width: width)
            }
        }
        let fixed = zip(items, sizes).reduce(CGFloat(0)) { total, pair in
            Self.truncates(pair.0) ? total : total + pair.1.width
        }
        var left = max(width - fixed - spacing, 0)
        // Truncating items first, as wide as they are, then spacers share what's left.
        for index in items.indices where Self.truncates(items[index]) {
            let given = min(sizes[index].width, left)
            left -= given
            sizes[index].width = given
            if case .label(let text, _, _, let lines, _) = items[index], lines > 1 {
                sizes[index].height = style.height(of: text, width: given, lines: lines)
            }
        }
        let fillers = items.filter(Self.fills).count
        for index in items.indices where Self.fills(items[index]) {
            sizes[index].width += left / CGFloat(fillers)
        }
        let rows = zip(items, sizes).map { Self.firstRow(of: $0, height: $1.height) }
        let row = rows.max() ?? 0
        var height: CGFloat = 0
        var x: CGFloat = 0
        var placed: [(LineItem, CGRect)] = []
        for (index, item) in items.enumerated() {
            if index > 0 { x += Self.gap(after: items[index - 1], style: style) }
            let size = sizes[index]
            let frame = CGRect(x: x, y: (row - rows[index]) / 2, width: size.width, height: size.height)
            placed.append((item, frame))
            height = max(height, frame.maxY)
            x += size.width
        }
        return (ceil(height), placed)
    }

    /// The height of an item's first row: a label's first line, anything else whole.
    private static func firstRow(of item: LineItem, height: CGFloat) -> CGFloat {
        switch item {
        case .label(let text, _, _, _, _):
            guard text.length > 0, let font = text.attribute(.font, at: 0, effectiveRange: nil) as? PlatformFont else {
                return height
            }
            return min(RowStyle.lineHeight(font), height)
        case .badge, .symbol, .robot, .spinner, .dot, .spacer, .hairline, .elapsed, .copy, .menu, .chevron, .link,
            .marked:
            return height
        }
    }

    /// The room after `item` on a line: a disclosure's chevron sits `space.xs + 2` from its label
    /// (`PitonDisclosure`), everything else `space.s` apart.
    private static func gap(after item: LineItem, style: RowStyle) -> CGFloat {
        switch item {
        case .chevron(.disclosure, _, _): style.space.xs + 2
        case .chevron(.block, _, _), .label, .badge, .symbol, .robot, .spinner, .dot, .spacer, .hairline, .elapsed,
            .copy, .menu, .link, .marked:
            style.space.s
        }
    }

    /// Whether `item` gives up width when its line is too narrow for all of it.
    private static func truncates(_ item: LineItem) -> Bool {
        switch item {
        case .label(_, _, let truncates, _, _): truncates
        case .link: true
        case .badge, .symbol, .robot, .spinner, .dot, .spacer, .hairline, .elapsed, .copy, .menu, .chevron, .marked:
            false
        }
    }

    /// Whether `item` shares what's left of its line.
    private static func fills(_ item: LineItem) -> Bool {
        switch item {
        case .spacer, .hairline: true
        case .label, .badge, .symbol, .robot, .spinner, .dot, .elapsed, .copy, .menu, .chevron, .link, .marked: false
        }
    }

    /// A system symbol's size at a point size, as SwiftUI draws `Image(systemName:)` at that font size: its image's,
    /// often wider than the point size, never shorter than it.
    private static func symbolSize(
        _ name: String, size: CGFloat, color: PlatformColor, weight: SymbolWeight = .regular
    ) -> CGSize {
        guard let image = symbolImage(name, size: size, color: color, weight: weight) else {
            return CGSize(width: size, height: size)
        }
        return CGSize(width: ceil(image.size.width), height: max(ceil(image.size.height), size))
    }

    /// An item's natural size.
    private func size(of item: LineItem, width: CGFloat) -> CGSize {
        switch item {
        case .label(let text, _, _, let lines, _):
            let font = (text.length > 0 ? text.attribute(.font, at: 0, effectiveRange: nil) as? PlatformFont : nil)
            let line = font.map(RowStyle.lineHeight) ?? style.labelLine
            let ideal = style.width(of: text)
            if lines > 1, ideal > width {
                return CGSize(width: width, height: style.height(of: text, width: width, lines: lines))
            }
            return CGSize(width: ideal, height: line)
        case .link(let text, _, _):
            return CGSize(width: style.width(of: text), height: style.labelLine)
        case .badge(let text, let role):
            let attributed = BadgeMeasure.text(text, role: role, style: style)
            return CGSize(width: BadgeMeasure.width(attributed, style: style), height: BadgeMeasure.height(style))
        case .symbol(let name, let size, let color), .marked(let name, let size, let color, _):
            return Self.symbolSize(name, size: size, color: color)
        case .robot(let size, _): return CGSize(width: size, height: size)
        case .spinner(let side): return CGSize(width: side, height: side)
        case .dot(_, let side): return CGSize(width: side, height: side)
        case .spacer(let min): return CGSize(width: min, height: 0)
        case .hairline: return CGSize(width: 0, height: style.borderWidth)
        case .elapsed(_, let font, _):
            // Room for "59m 59s" in its digits, so the line doesn't move as it ticks.
            let text = NSAttributedString(string: "59m 59s", attributes: [.font: font])
            return CGSize(width: style.width(of: text), height: RowStyle.lineHeight(font))
        // At the symbol's size: the button's room around it reaches past the line (`glyphEdge`), so the symbol, not
        // its room, lines up with the edge and sets the line's height.
        case .copy, .menu:
            let side = LineItem.glyphSide(item, style: style)
            return CGSize(width: side, height: side)
        case .chevron(let chevron, let expanded, let size):
            // A disclosure's turns in place: its room is its widest, the symbol's longer side.
            let symbol = LineItem.chevronSymbol(chevron, expanded: expanded)
            let natural = Self.symbolSize(symbol.name, size: size, color: style.dim, weight: symbol.weight)
            switch chevron {
            case .block: return natural
            case .disclosure:
                let side = max(natural.width, natural.height)
                return CGSize(width: side, height: side)
            }
        }
    }
}

extension PlacedPart {
    /// A placeholder while a container's children are placed (replaced before `place` returns).
    fileprivate static var gapMarker: PlacedPart { .rule("", .clear, .zero) }
}
