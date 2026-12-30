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
    /// `short` takes its place on a line too narrow for all its items whole.
    case label(
        NSAttributedString, short: NSAttributedString? = nil, truncates: Bool = false, lines: Int = 1,
        middle: Bool = false)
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
    /// A label that runs `action` when clicked, with a tooltip: one line, cut with … when it doesn't fit.
    case link(NSAttributedString, tooltip: String, action: @MainActor () -> Void)
    /// A symbol with a tooltip (a queued message being edited).
    case marked(String, size: CGFloat, color: PlatformColor, tooltip: String)

    /// What a line's items say to accessibility: their texts.
    static func spoken(_ items: [LineItem]) -> String {
        items.compactMap { item -> String? in
            switch item {
            case .label(let text, _, _, _, _), .link(let text, _, _): text.string
            case .badge(let text, _): text
            case .symbol, .robot, .spinner, .dot, .spacer, .hairline, .elapsed, .copy, .menu, .chevron, .marked: nil
            }
        }.joined(separator: " ")
    }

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

/// What a click or tap on a line runs, and how far past the line it takes them: a fold's header in a card takes the
/// card's padding around it too. The reach moves nothing: the line draws where it would without it.
struct LineTap {
    var top: CGFloat = 0
    var leading: CGFloat = 0
    var bottom: CGFloat = 0
    var trailing: CGFloat = 0
    let action: @MainActor () -> Void

    /// The tap of a card's header: the card's `padding` above and beside it, and `below` it the room to what follows, or
    /// the padding when nothing does.
    static func header(padding: CGFloat, below: CGFloat, action: @escaping @MainActor () -> Void) -> LineTap {
        LineTap(top: padding, leading: padding, bottom: below, trailing: padding, action: action)
    }
}

/// A card's look (`PitonCard`): its surface, outline, marker, and what it does beyond showing its content.
struct CardLook {
    var fill: PlatformColor?
    /// Its outline: none when nil, as for every card that reads by its fill (only a queued message, without one, has it).
    var border: PlatformColor?
    /// A dashed outline (a queued message's).
    var dashed = false
    /// Its leading corners square: a bar runs down its whole leading edge (a banner's), flush with it.
    var squareLeading = false
    /// The bar at its leading edge, centered on its heading (its first line).
    var marker: PlatformColor?
    /// A light sweeping along its bottom edge and back along its top while it works.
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
    /// A message of the user's: its text, cut with a control under it when it's long and folded.
    case message(String, MarkdownText, MessageFolding)
    /// One line of items; `tap` makes the whole line a button (a fold's header, a call's row).
    case line(String, [LineItem], tap: LineTap? = nil, tooltip: String? = nil)
    case stack([RowNode], spacing: CGFloat)
    case inset(RowNode, top: CGFloat = 0, leading: CGFloat = 0, bottom: CGFloat = 0, trailing: CGFloat = 0)
    /// Its content over `share` of the width (0 to 1), against the trailing edge.
    case trailing(RowNode, share: CGFloat)
    /// Its content in a card, `padding` inside.
    case card(String, CardLook, padding: CGFloat, RowNode)
    /// Its content on the base surface, square and without an outline (a tool's output, a diff), `padding` inside.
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

/// A placed line's tap: what it runs, and where it takes clicks and taps, in the row's space.
struct PlacedTap {
    let frame: CGRect
    let action: @MainActor () -> Void
}

/// A placed part: what a row view draws, and where, in the row's space.
enum PlacedPart {
    /// A text; one taller than its frame is cut there.
    case text(String, RowTextSource, CGRect)
    case line(String, [(item: LineItem, frame: CGRect)], CGRect, tap: PlacedTap?, tooltip: String?)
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
