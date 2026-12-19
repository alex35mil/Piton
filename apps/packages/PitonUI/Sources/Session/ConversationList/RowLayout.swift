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

    init(context: RowContext, style: RowStyle) {
        self.context = context
        placer = RowPlacer(style: style)
    }

    var style: RowStyle { placer.style }

    /// A new style (the theme or its fonts changed): every row is laid out anew.
    func restyle(_ style: RowStyle) {
        guard style !== placer.style else { return }
        placer = RowPlacer(style: style)
    }

    /// `row` laid out at `width`.
    func layout(_ row: ConversationRow, width: CGFloat) -> RowLayout {
        let node = RowBuilder(style: placer.style, context: context).node(row)
        let placed = placer.place(node, row: Self.key(row.id), width: max(width, 1))
        return RowLayout(height: ceil(placed.height), parts: placed.parts)
    }

    /// Lets go of what's kept for rows no longer in `ids`.
    func prune(keeping ids: Set<RowID>) {
        placer.prune(keeping: Set(ids.map(Self.key)))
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
