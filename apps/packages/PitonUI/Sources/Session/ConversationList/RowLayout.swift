import Foundation
import PitonKit

/// A row laid out: its height, and its parts placed in its space (x from the column's content edge, y from its top).
/// The room between rows (`RowStyle.spacing`) isn't in `height`.
struct RowLayout {
    let height: CGFloat
    let parts: [PlacedPart]
    /// The user's messages in it that have something to fold, top to bottom.
    let folds: [PlacedFold]
}

/// Lays rows out: each row's parts from its content (`RowBuilder`), placed at a width (`RowPlacer`). The one layout a
/// row's height and its view both come from, without a view, on either platform.
@MainActor
final class RowLayouts {
    let context: RowContext
    private var placer: RowPlacer
    /// Each row's last layout, and what it was laid out for (the row, the width, the row's own state's revision, which
    /// a visible height change also moves for the rows it sizes, and what's open of its messages): its height's pass and
    /// its view's take the same one.
    private var last: [RowID: Kept] = [:]

    private struct Kept {
        let row: ConversationRow
        let width: CGFloat
        let revision: Int
        let folds: [MessageFold]
        let layout: RowLayout
    }

    init(context: RowContext, style: RowStyle) {
        self.context = context
        placer = RowPlacer(style: style)
    }

    var style: RowStyle { placer.style }

    /// A new style (the theme or its fonts changed): every row is laid out anew.
    func restyle(_ style: RowStyle) {
        guard style !== placer.style else { return }
        placer = RowPlacer(style: style)
        last = [:]
    }

    /// `row` laid out at `width`: an entry's last layout when nothing it depends on changed (the entry, the width, its
    /// own state: a fold, a fetched output, a diagram's page, the visible height an expanded run keeps to), else a new
    /// one. The tail is laid out each time.
    func layout(_ row: ConversationRow, width: CGFloat) -> RowLayout {
        let revision = context.revisions[row.id] ?? 0
        let folds = row.messages.map { context.folds[$0] }
        let keeps: Bool =
            switch row {
            case .entry: true
            case .tail, .end: false
            }
        if keeps, let kept = last[row.id], kept.width == width, kept.revision == revision, kept.folds == folds,
            kept.row == row
        {
            return kept.layout
        }
        let node = RowBuilder(style: placer.style, context: context).node(row)
        let placed = placer.place(node, row: Self.key(row.id), width: max(width, 1))
        let layout = RowLayout(height: ceil(placed.height), parts: placed.parts, folds: placed.folds)
        if keeps { last[row.id] = Kept(row: row, width: width, revision: revision, folds: folds, layout: layout) }
        return layout
    }

    /// What hides the `index`th match of `matcher` in `row`, laid out at `width`: the message, and its code block when the
    /// match is past what that shows; nil when the match shows.
    func hiding(_ index: Int, _ matcher: TextMatcher, in row: ConversationRow, width: CGFloat) -> (
        message: String, code: String?
    )? {
        let key = Self.key(row.id)
        for fold in layout(row, width: width).folds {
            guard let match = placer.match(index, matcher, id: fold.id, row: key) else { continue }
            switch match {
            case .text: break
            case .embedded(let block, _, _, let share):
                guard let code = fold.codes.first(where: { $0.code == block.text }),
                    !fold.fold.openCode.contains(code.code)
                else { break }
                let line = Int((share * CGFloat(code.lineCount)).rounded())
                // Lines that wrap take more room than theirs: only the first surely shows.
                let shown =
                    switch code.kind {
                    case .code: CodeFold.shown
                    case .text: 1
                    }
                if line >= shown { return (fold.message, code.code) }
            }
            // A line that starts above the cut shows whole: the cut is after one. In a block it may be cut through.
            let source = layout(row, width: width).parts.lazy.compactMap { part -> RowTextSource? in
                if case .text(fold.id, let source, _) = part { source } else { nil }
            }.first
            guard fold.isCut, let source, let top = placer.top(of: index, matcher, in: source, id: fold.id, row: key)
            else { return nil }
            return top + style.labelLine > fold.shown ? (fold.message, nil) : nil
        }
        return nil
    }

    /// How far below the top of `row`, laid out at `width`, its `index`th match of `matcher` starts; nil when its texts
    /// have none.
    func top(of index: Int, _ matcher: TextMatcher, in row: ConversationRow, width: CGFloat) -> CGFloat? {
        for part in layout(row, width: width).parts {
            guard case .text(let id, let text, let frame) = part else { continue }
            if let top = placer.top(of: index, matcher, in: text, id: id, row: Self.key(row.id)) {
                return frame.minY + top
            }
        }
        return nil
    }

    /// Lets go of what's kept for rows no longer in `ids`.
    func prune(keeping ids: Set<RowID>) {
        placer.prune(keeping: Set(ids.map(Self.key)))
        last = last.filter { ids.contains($0.key) }
    }

    /// The agent's robot beside "Agent": a little larger than the label.
    static func robotSize(_ style: RowStyle) -> CGFloat {
        ceil(style.typography.points(.label) * 1.2)
    }

    private static func key(_ id: RowID) -> String {
        switch id {
        case .entry(let item): "e\(item)"
        case .tail: "tail"
        case .end: "end"
        }
    }
}
