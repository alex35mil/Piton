import Foundation
import PitonKit

/// A row laid out: its height, and its parts placed in its space (x from the column's content edge, y from its top).
/// The room between rows (`RowStyle.spacing`) isn't in `height`.
struct RowLayout {
    let height: CGFloat
    let parts: [PlacedPart]
}

/// Lays rows out: each row's parts from its content (`RowBuilder`), placed at a width (`RowPlacer`). The one layout a
/// row's height and its view both come from, without a view, on either platform.
@MainActor
final class RowLayouts {
    let context: RowContext
    private var placer: RowPlacer
    /// Each row's last layout, and what it was laid out for (the row, the width, the visible height, the row's own
    /// state's revision): its height's pass and its view's take the same one.
    private var last:
        [RowID: (row: ConversationRow, width: CGFloat, visible: CGFloat, revision: Int, layout: RowLayout)] =
            [:]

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

    /// `row` laid out at `width`: an entry's last layout when nothing it depends on changed (the entry, the width, the
    /// visible height an expanded block keeps to, its own state: a fold, a fetched output, a diagram's page), else a new
    /// one. The tail is laid out each time: its pending messages' status is the prompt box's, not the row's.
    func layout(_ row: ConversationRow, width: CGFloat) -> RowLayout {
        let visible = context.visibleHeight
        let revision = context.revisions[row.id] ?? 0
        let keeps: Bool =
            switch row {
            case .entry: true
            case .tail, .end: false
            }
        if keeps, let kept = last[row.id], kept.width == width, kept.visible == visible, kept.revision == revision,
            kept.row == row
        {
            return kept.layout
        }
        let node = RowBuilder(style: placer.style, context: context).node(row)
        let placed = placer.place(node, row: Self.key(row.id), width: max(width, 1))
        let layout = RowLayout(height: ceil(placed.height), parts: placed.parts)
        if keeps { last[row.id] = (row, width, visible, revision, layout) }
        return layout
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
