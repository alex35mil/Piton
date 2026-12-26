import PitonKit
import SwiftUI

/// Code drawn as lines of runs in the code font, each run in its meaning's theme color: a highlighted block, a file, or
/// a diff. Optional line-number gutters (one number, or a diff's old and new), diff markers and backgrounds, and
/// sideways scrolling. `.bounded` (a file, a diff) also scrolls down; the caller bounds the height.
/// `.whole` (a diagram's source) is as tall as its lines and scrolls only sideways. `.wrapped` (a change the user approves,
/// which has to be read whole) is too, but its long lines go on under their start; lines wrap nowhere else. `.page` (a file
/// or a diff on a screen of its own) is a centered column at most `pageColumns` characters wide, which scrolls down from
/// anywhere in the view and sideways by itself.
///
/// What scrolls down draws only the rows in view (`CodeCanvas`), so its length costs nothing; `.whole` is one native text
/// view (`PitonTextView` over `CodeText`), as a message's code is. In both a selection spans every line; the gutters,
/// markers, and bands are drawn beside the text, outside the selection and a copy.
struct PitonCode: View {
    enum Height {
        case bounded, whole, wrapped, page
    }

    /// A page's most characters on a line, its gutter apart; a longer line scrolls.
    static let pageColumns = 120
    /// Room for a page's gutter: two line numbers and a marker, in characters.
    private static let gutterColumns = 14

    /// The room around the code: `.tight` for a diff or a file, whose line bands run to the edges; `.roomy` for a
    /// message's code block, which reads as a block of its own.
    enum Inset {
        case tight, roomy
    }

    let rows: [CodeRow]
    var size: TextSize = .footnote
    var height: Height = .bounded
    var inset: Inset = .tight
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    /// The scroll view's width: the code is at least as wide, so a diff's bands reach its edge.
    @State private var visible: CGFloat = 0
    /// Opens a diff's fold; nil when they don't open.
    var openFold: ((Int) -> Void)?

    init(
        _ rows: [CodeRow], size: TextSize = .footnote, height: Height = .bounded, inset: Inset = .tight,
        openFold: ((Int) -> Void)? = nil
    ) {
        self.rows = rows
        self.size = size
        self.height = height
        self.inset = inset
        self.openFold = openFold
    }

    static func horizontal(_ inset: Inset, theme: Theme) -> CGFloat {
        switch inset {
        case .tight: theme.space.s
        case .roomy: theme.space.m
        }
    }

    static func vertical(_ inset: Inset, theme: Theme) -> CGFloat {
        switch inset {
        case .tight: theme.space.xs
        case .roomy: theme.space.m
        }
    }

    var body: some View {
        switch height {
        case .bounded: canvas(.full, vertical: 0)
        case .page:
            canvas(
                .page(style.digit * CGFloat(Self.pageColumns + Self.gutterColumns)), vertical: theme.space.m)
        case .whole:
            measured(
                ScrollView(.horizontal) { text(wraps: false) }.scrollBounceBehavior(.basedOnSize, axes: .horizontal))
        case .wrapped: measured(text(wraps: true))
        }
    }

    private var style: CodeStyle { CodeStyle.cached(theme: theme, typography: typography, size: size) }

    private func canvas(_ layout: CodeCanvasLayout, vertical: CGFloat) -> some View {
        CodeCanvas(
            columns: [rows], style: style, layout: layout, horizontal: Self.horizontal(inset, theme: theme),
            vertical: vertical + Self.vertical(inset, theme: theme),
            edge: (theme.resolvedColor("color.border"), theme.borderWidth), open: openFold)
    }

    private func text(wraps: Bool) -> some View {
        let horizontal = Self.horizontal(inset, theme: theme)
        // Only what's drawn across the view (a diff's bands, folds, and blank rows) needs the code as wide as it; plain
        // code is as wide as its lines, so it's laid out once, without waiting for the view's width.
        let banded = rows.contains { row in
            switch row {
            case .line(let line): line.change != .none
            case .gap, .omitted, .blank: true
            }
        }
        return PitonTextView(
            source: CodeText(
                rows: rows, style: style, inset: horizontal, minWidth: banded ? max(visible, 0) : 0,
                trailing: horizontal, wraps: wraps)
        )
        .padding(.vertical, Self.vertical(inset, theme: theme))
    }

    /// The code as wide as `content`, whose width it needs.
    private func measured(_ content: some View) -> some View {
        content
            .onGeometryChange(for: CGFloat.self) {
                $0.size.width
            } action: {
                // Plain code's too: the view may show a diff next, at the same width, and hear of no change then.
                visible = $0
            }
    }
}
