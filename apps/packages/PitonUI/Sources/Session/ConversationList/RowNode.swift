import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

// A conversation row as a tree of parts (`RowNode`): text, a line of items, a card, a box, a scroll box, images. Its
// height and where each part goes (`RowPlacer`) come from the tree and a width alone, without a view, on either
// platform; each platform's row view draws the placed parts. One description for both, so a row is as tall as it draws.

/// Text a row shows in a text view (`TextKitView`): selectable, laid out by TextKit 2.
enum RowTextSource {
    case markdown(MarkdownText)
    case plain(PlainText)
    case code(CodeText)

    /// Whether lines wrap at the width given; text that doesn't scrolls sideways in its own scroll view.
    var wraps: Bool {
        switch self {
        case .markdown(let text): text.wraps
        case .plain(let text): text.wraps
        case .code(let text): text.wraps
        }
    }

    /// How far its view reaches past its frame on each side (inline code's fill).
    var bleed: CGFloat {
        switch self {
        case .markdown(let text): text.bleed
        case .plain(let text): text.bleed
        case .code(let text): text.bleed
        }
    }
}

/// Plain attributed text for a text view: a wrapping paragraph, or lines that don't wrap (a tool's output).
struct PlainText: TextSource {
    let text: NSAttributedString
    let wraps: Bool
    var vertical: CGFloat = 0
    var trailing: CGFloat = 0

    /// Text carries its own fonts and colors: its style is the text.
    var style: Int { 0 }

    static func == (a: PlainText, b: PlainText) -> Bool {
        a.wraps == b.wraps && a.vertical == b.vertical && a.text.isEqual(to: b.text)
    }

    func pieces(width: CGFloat) -> [TextPiece] {
        // Each line as tall as a label's: plain text in a row is as tall as the SwiftUI `Text` it replaces.
        [TextPiece(key: AnyHashable(text)) { [text] in RowStyle.labelLines(text) }]
    }
}

/// A one-line item of a row's line (`RowNode.line`).
enum LineItem {
    /// Text on one line, cut with … when it doesn't fit (`truncates`), or kept whole; `lines` > 1 wraps that far.
    case label(NSAttributedString, truncates: Bool = false, lines: Int = 1, middle: Bool = false)
    case badge(String, role: Role)
    /// A system symbol at `size` points.
    case symbol(String, size: CGFloat, color: PlatformColor)
    /// The agent's robot.
    case robot(size: CGFloat, color: PlatformColor)
    case spinner(side: CGFloat)
    /// A status dot.
    case dot(PlatformColor, side: CGFloat)
    /// Takes what's left, at least `min`.
    case spacer(min: CGFloat)
    /// Takes what's left, drawing a hairline across its middle (the queue's header).
    case hairline(PlatformColor)
    /// A running call's time since `since` (Unix ms), ticking each second.
    case elapsed(since: Int64, font: PlatformFont, color: PlatformColor)
    /// A faint copy symbol that copies `text()`; `hover`: shown only while the pointer is over its card.
    case copy(label: String, hover: Bool, text: @MainActor () -> String)
    /// The ellipsis button that opens `entries` in the window's menu.
    case menu(help: String, entries: @MainActor () -> [MenuEntry])
    /// A fold's chevron: a block's (`expanded` turns it down) or a disclosure's (`PitonDisclosure`: semibold, turned
    /// by 90°, closer to its label).
    case chevron(Chevron, expanded: Bool, size: CGFloat)
    /// A label that runs `action` when clicked, with a tooltip.
    case link(NSAttributedString, tooltip: String, action: @MainActor () -> Void)
    /// A symbol with a tooltip (a queued message being edited).
    case marked(String, size: CGFloat, color: PlatformColor, tooltip: String)

    /// A copy or menu button's symbol size: the copy's faint symbol at the label size, the menu's the theme's icon
    /// glyph. The button's room around it is `style.glyph` square.
    static func glyphSide(_ item: LineItem, style: RowStyle) -> CGFloat {
        switch item {
        case .copy: style.typography.points(.label)
        case .menu: style.glyphSymbol
        case .label, .badge, .symbol, .robot, .spinner, .dot, .spacer, .hairline, .elapsed, .chevron, .link, .marked: 0
        }
    }

    /// How a fold's chevron looks.
    enum Chevron {
        /// A block's header: down when open, regular weight.
        case block
        /// A disclosure's (`PitonDisclosure`): right, turned down when open, semibold, `space.xs + 2` from its label.
        case disclosure
    }

    /// A chevron's symbol and weight.
    static func chevronSymbol(_ chevron: Chevron, expanded: Bool) -> (name: String, weight: SymbolWeight) {
        switch chevron {
        case .block: (expanded ? "chevron.down" : "chevron.right", .regular)
        case .disclosure: ("chevron.right", .semibold)
        }
    }

    /// How far a disclosure's chevron turns: down when open.
    static func chevronTurn(_ chevron: Chevron, expanded: Bool) -> CGFloat {
        switch chevron {
        case .block: 0
        case .disclosure: expanded ? .pi / 2 : 0
        }
    }
}

/// A card's look (`PitonCard`): its surface, outline, marker, and what it does beyond showing its content.
struct CardLook {
    var fill: PlatformColor?
    var border: PlatformColor?
    /// A dashed outline (a queued message's).
    var dashed = false
    /// Its leading corners square: a bar runs down its whole leading edge (a banner's), flush with it.
    var squareLeading = false
    /// The bar at its leading edge, centered on its heading (its first line).
    var marker: PlatformColor?
    /// A light sweeping along its bottom edge while it works.
    var light = false
    /// Its right-click menu, when it has one.
    var menu: (@MainActor () -> [MenuEntry])?
    /// Whether its hover-revealed copy buttons show while the pointer is over it.
    var hover = false
    var opacity: CGFloat = 1
}

/// A row's parts. `id`s name parts within a row, so a row view keeps each part's view as its content changes.
indirect enum RowNode {
    case text(String, RowTextSource)
    /// One line of items; `tap` makes the whole line a button (a fold's header, a call's row).
    case line(String, [LineItem], tap: (@MainActor () -> Void)? = nil, tooltip: String? = nil)
    case stack([RowNode], spacing: CGFloat)
    case inset(RowNode, top: CGFloat = 0, leading: CGFloat = 0, bottom: CGFloat = 0, trailing: CGFloat = 0)
    /// Its content in a card, `padding` inside.
    case card(String, CardLook, padding: CGFloat, RowNode)
    /// Its content on the base surface in a square hairline (a tool's output, a diff), `padding` inside.
    case box(String, padding: CGFloat, RowNode)
    /// Its content scrolling inside when it's taller than `max` (an expanded tool block).
    case scroll(String, max: CGFloat, RowNode)
    case images(String, [ImageSource])
    /// A hairline across, or a line of items between two hairlines (`center`).
    case rule(String, color: PlatformColor, center: [LineItem]?, tooltip: String?)
    /// A bar down its leading edge, its content `inset` after it.
    case bar(String, color: PlatformColor, inset: CGFloat, RowNode)
    /// A Piton outline button.
    case button(String, title: String, role: Role, action: @MainActor () -> Void)
    case gap(CGFloat)

    /// A stack that leaves out nothing: `nil`s are dropped.
    static func column(_ nodes: [RowNode?], spacing: CGFloat) -> RowNode {
        .stack(nodes.compactMap { $0 }, spacing: spacing)
    }
}

/// A placed part: what a row view draws, and where, in the row's space.
enum PlacedPart {
    case text(String, RowTextSource, CGRect)
    case line(String, [(item: LineItem, frame: CGRect)], CGRect, tap: (@MainActor () -> Void)?, tooltip: String?)
    case card(String, CardLook, CGRect, marker: CGRect?)
    case box(String, CGRect)
    /// A scroll box: its frame, its content's height, and its content's parts in the content's space.
    case scroll(String, CGRect, content: CGFloat, [PlacedPart])
    case images(String, [ImageSource], CGRect)
    case rule(String, PlatformColor, CGRect)
    case bar(String, PlatformColor, CGRect)
    case button(String, title: String, role: Role, action: @MainActor () -> Void, CGRect)
    /// An invisible area for a tooltip (a divider's).
    case tooltip(String, String, CGRect)
}

/// Lays out a row's tree: each part's height at a width, and where it goes. Text is measured without a view
/// (`TextMeasurer`), each part's kept per row so a growing message lays out only its changed pieces.
@MainActor
final class RowPlacer {
    let style: RowStyle
    private var measurers: [String: AnyObject] = [:]
    /// The row the parts belong to: its measurers are its own.
    private var row = ""

    init(style: RowStyle) {
        self.style = style
    }

    /// `node`'s height at `width`, and its parts placed from the row's top-left.
    func place(_ node: RowNode, row: String, width: CGFloat) -> (height: CGFloat, parts: [PlacedPart]) {
        self.row = row
        var parts: [PlacedPart] = []
        let height = place(node, at: CGPoint.zero, width: max(width, 1), into: &parts)
        return (height, parts)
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
        case .line(let id, let items, let tap, let tooltip):
            let placed = placeLine(items, width: width)
            let frame = CGRect(x: origin.x, y: origin.y, width: width, height: placed.height)
            let shifted = placed.items.map { ($0.item, $0.frame.offsetBy(dx: origin.x, dy: origin.y)) }
            parts.append(.line(id, shifted, frame, tap: tap, tooltip: tooltip))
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
            let height = NativeImageStrip.height(style)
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
            let size = NativeOutlineButton.size(title, style: style)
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

    func measure(_ text: RowTextSource, id: String, width: CGFloat) -> CGFloat {
        let key = "\(row)|\(id)"
        switch text {
        case .markdown(let source): return measurer(key, MarkdownText.self).height(source, width: width)
        case .plain(let source): return measurer(key, PlainText.self).height(source, width: width)
        case .code(let source): return measurer(key, CodeText.self).height(source, width: width)
        }
    }

    private func measurer<Source: TextSource>(_ key: String, _: Source.Type) -> TextMeasurer<Source> {
        if let kept = measurers[key] as? TextMeasurer<Source> { return kept }
        let made = TextMeasurer<Source>()
        measurers[key] = made
        return made
    }

    // MARK: Lines

    /// A line's items from its leading edge: fixed items at their size, a truncating label as wide as it is up to
    /// what's left, spacers sharing the rest. Items are centered on the line.
    func placeLine(_ items: [LineItem], width: CGFloat) -> (height: CGFloat, items: [(item: LineItem, frame: CGRect)]) {
        var sizes = items.map { size(of: $0, width: width) }
        let spacing = items.dropLast().reduce(CGFloat(0)) { $0 + Self.gap(after: $1, style: style) }
        let fixed = zip(items, sizes).reduce(CGFloat(0)) { total, pair in
            switch pair.0 {
            case .label(_, let truncates, _, _) where truncates: total
            case .label, .badge, .symbol, .robot, .spinner, .dot, .spacer, .hairline, .elapsed, .copy, .menu,
                .chevron, .link, .marked:
                total + pair.1.width
            }
        }
        var left = max(width - fixed - spacing, 0)
        // Truncating labels first, as wide as they are, then spacers share what's left.
        for index in items.indices {
            guard case .label(let text, true, let lines, _) = items[index] else { continue }
            let ideal = sizes[index].width
            let given = min(ideal, left)
            left -= given
            let height = lines > 1 ? style.height(of: text, width: given, lines: lines) : sizes[index].height
            sizes[index] = CGSize(width: given, height: height)
        }
        let fillers = items.filter(Self.fills).count
        for index in items.indices where Self.fills(items[index]) {
            sizes[index].width += left / CGFloat(fillers)
        }
        let height = max(sizes.map(\.height).max() ?? 0, 0)
        var x: CGFloat = 0
        var placed: [(LineItem, CGRect)] = []
        for (index, item) in items.enumerated() {
            if index > 0 { x += Self.gap(after: items[index - 1], style: style) }
            let size = sizes[index]
            placed.append((item, CGRect(x: x, y: (height - size.height) / 2, width: size.width, height: size.height)))
            x += size.width
        }
        return (ceil(height), placed)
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
        case .label(let text, _, let lines, _):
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
            let attributed = NativeBadge.text(text, role: role, style: style)
            return CGSize(width: NativeBadge.width(attributed, style: style), height: NativeBadge.height(style))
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

/// A text's height without a view: a text source laid out by TextKit 2 at a width, as `TextKitView.measure` lays it out
/// (the same container, the same fragment delegate), so the height a part gets is the height its text view draws. Only
/// the pieces from the first one that changed are laid out again, as `TextState` does for a view.
@MainActor
final class TextMeasurer<Source: TextSource> {
    private let storage = NSTextContentStorage()
    private let text = NSTextStorage()
    private let manager = NSTextLayoutManager()
    private let container = NSTextContainer(size: CGSize(width: 1, height: CGFloat.greatestFiniteMagnitude))
    private var pieces: [(key: AnyHashable, length: Int)] = []
    private var style: Source.Style?
    private var width: CGFloat = -1
    private var measured: CGFloat?

    init() {
        container.lineFragmentPadding = 0
        manager.textContainer = container
        manager.delegate = DecoratingLayout.shared
        storage.textStorage = text
        storage.addTextLayoutManager(manager)
    }

    func height(_ source: Source, width given: CGFloat) -> CGFloat {
        if style != source.style {
            pieces = []
            style = source.style
            measured = nil
        }
        // Text wraps at its part's width (its view reaches `bleed` past it on each side); text that doesn't wrap keeps
        // its lines whatever the width.
        let width = source.wraps ? max(given, 1) : TextKitView.unbounded
        if width != self.width {
            self.width = width
            container.size = CGSize(width: width, height: CGFloat.greatestFiniteMagnitude)
            manager.invalidateLayout(for: manager.documentRange)
            measured = nil
        }
        let next = source.pieces(width: width)
        var same = 0
        var offset = 0
        while same < pieces.count, same < next.count, pieces[same].key == next[same].key {
            offset += pieces[same].length
            same += 1
        }
        if same < pieces.count || same < next.count {
            let tail = NSMutableAttributedString()
            var kept = Array(pieces[..<same])
            for piece in next[same...] {
                let made = piece.make()
                tail.append(made)
                kept.append((piece.key, made.length))
            }
            storage.performEditingTransaction {
                text.replaceCharacters(in: NSRange(location: offset, length: text.length - offset), with: tail)
            }
            pieces = kept
            measured = nil
        }
        if let measured { return measured }
        manager.ensureLayout(for: manager.documentRange)
        let height = ceil(manager.usageBoundsForTextContainer.height) + source.vertical * 2
        measured = height
        return height
    }
}
