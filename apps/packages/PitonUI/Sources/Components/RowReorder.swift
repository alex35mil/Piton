import SwiftUI

/// Rows reordered by dragging: each has a handle (`RowReorderHandle`) that lifts it, the others make room as it passes
/// them, and letting go saves the new order once. The rows keep that order until the list itself changes
/// (`listChanged`), or slide back when it's refused. `PitonListEditor` uses it for a list whose order matters.
@MainActor
@Observable
final class RowReorder {
    private enum Phase {
        case resting
        /// Row `id` is `offset` from its place.
        case dragging(id: String, offset: CGFloat)
        /// Dropped: the order asked for, until the list has it or the save is refused. A save that took doesn't end it:
        /// a pushed page gets the changed list a moment after, and would show the old order in between.
        case dropped([String])
    }

    private var phase = Phase.resting
    @ObservationIgnored private var heights: [String: CGFloat] = [:]

    /// `items` as they show: in the order dropped, else their own.
    func shown<Item: Identifiable>(_ items: [Item]) -> [Item] where Item.ID == String {
        switch phase {
        case .resting, .dragging: return items
        case .dropped(let order):
            // An item that came meanwhile goes last.
            let place = { (item: Item) in order.firstIndex(of: item.id) ?? order.count }
            return items.sorted { place($0) < place($1) }
        }
    }

    var isDragging: Bool {
        switch phase {
        case .dragging: true
        case .resting, .dropped: false
        }
    }

    /// Whether a row can be lifted: not while the list doesn't have the last order yet, which the next would start from.
    var isEnabled: Bool {
        switch phase {
        case .resting, .dragging: true
        case .dropped: false
        }
    }

    func isLifted(_ id: String) -> Bool {
        switch phase {
        case .dragging(let dragged, _): dragged == id
        case .resting, .dropped: false
        }
    }

    func measured(_ id: String, height: CGFloat) { heights[id] = height }

    /// How far row `id` is from its place among `order`: the lifted one where it's dragged, the ones it passed out of
    /// its way.
    func offset(_ id: String, in order: [String]) -> CGFloat {
        switch phase {
        case .resting, .dropped: return 0
        case .dragging(let dragged, let offset):
            guard dragged != id else { return offset }
            guard let from = order.firstIndex(of: dragged), let index = order.firstIndex(of: id) else { return 0 }
            let to = Self.target(from: from, offset: offset, heights: order.map(height))
            if from < index, index <= to { return -height(dragged) }
            if to <= index, index < from { return height(dragged) }
            return 0
        }
    }

    func drag(_ id: String, by offset: CGFloat) {
        switch phase {
        case .resting, .dragging: phase = .dragging(id: id, offset: offset)
        case .dropped: break
        }
    }

    /// Lets the lifted row go: saves the order it makes, or puts it back when that's the same.
    func drop(in order: [String], save: @escaping ([String]) async -> Bool) {
        switch phase {
        case .resting, .dropped: break
        case .dragging(let id, let offset):
            guard let from = order.firstIndex(of: id) else { return cancel() }
            move(from, to: Self.target(from: from, offset: offset, heights: order.map(height)), in: order, save: save)
        }
    }

    /// Puts the row at `from` at `to` and saves the order.
    func move(_ from: Int, to: Int, in order: [String], save: @escaping ([String]) async -> Bool) {
        guard from != to, order.indices.contains(from), order.indices.contains(to) else { return cancel() }
        var next = order
        next.insert(next.remove(at: from), at: to)
        withAnimation(.snappy(duration: 0.2)) { phase = .dropped(next) }
        Task {
            guard await !save(next) else { return }
            // Refused: back to the order the list has, unless it changed meanwhile.
            switch phase {
            case .dropped(next): withAnimation(.snappy(duration: 0.2)) { phase = .resting }
            case .dropped, .resting, .dragging: break
            }
        }
    }

    /// The list's own order changed: the rows follow it again.
    func listChanged() {
        switch phase {
        case .dropped: phase = .resting
        case .resting, .dragging: break
        }
    }

    /// A drag that ended without a drop (the system took the touch): the row goes back.
    func cancel() {
        switch phase {
        case .dragging: withAnimation(.snappy(duration: 0.2)) { phase = .resting }
        case .resting, .dropped: break
        }
    }

    private func height(_ id: String) -> CGFloat { heights[id] ?? 0 }

    /// Where the row at `from`, dragged by `offset`, would land: past every row whose middle its leading edge crossed.
    static func target(from: Int, offset: CGFloat, heights: [CGFloat]) -> Int {
        var target = from
        var passed: CGFloat = 0
        while offset > 0, target + 1 < heights.count, offset > passed + heights[target + 1] / 2 {
            passed += heights[target + 1]
            target += 1
        }
        while offset < 0, target > 0, -offset > passed + heights[target - 1] / 2 {
            passed += heights[target - 1]
            target -= 1
        }
        return target
    }
}

/// The handle that lifts its row. The drag starts at once, so it wins over the page's scroll. VoiceOver moves the row
/// with its actions, Move Up and Move Down.
struct RowReorderHandle: View {
    let reorder: RowReorder
    let id: String
    let title: String
    /// The rows' order as shown.
    let order: [String]
    let save: ([String]) async -> Bool
    /// Whether the handle is held. A gesture state, so it also ends with a drag the system cancels.
    @GestureState private var held = false
    @Environment(\.theme) private var theme

    var body: some View {
        let index = order.firstIndex(of: id) ?? 0
        Image(systemName: "line.3.horizontal")
            .font(.system(size: theme.typography.points(.settings(.detail)), weight: .medium))
            .foregroundStyle(theme.dim)
            .opacity(reorder.isEnabled ? 1 : 0.4)
            .frame(width: PitonRowAction.size, height: PitonRowAction.size)
            .contentShape(Rectangle())
            .highPriorityGesture(
                // Global: the handle moves with its row.
                DragGesture(minimumDistance: 0, coordinateSpace: .global)
                    .updating($held) { _, held, _ in held = true }
                    .onChanged { value in
                        withAnimation(.snappy(duration: 0.2)) { reorder.drag(id, by: value.translation.height) }
                    }
                    .onEnded { _ in reorder.drop(in: order, save: save) }
            )
            .onChange(of: held) { _, held in
                if !held { reorder.cancel() }
            }
            .accessibilityElement()
            .accessibilityLabel("Reorder \(title)")
            .accessibilityValue("\(index + 1) of \(order.count)")
            .accessibilityActions {
                if index > 0 {
                    Button("Move Up") { reorder.move(index, to: index - 1, in: order, save: save) }
                }
                if index + 1 < order.count {
                    Button("Move Down") { reorder.move(index, to: index + 1, in: order, save: save) }
                }
            }
    }
}

extension View {
    /// A row `reorder` moves: drawn where it is in the drag, lifted over the others while it's the one dragged.
    func reordered(_ id: String, in order: [String], by reorder: RowReorder) -> some View {
        modifier(ReorderedRow(reorder: reorder, id: id, order: order))
    }
}

private struct ReorderedRow: ViewModifier {
    let reorder: RowReorder
    let id: String
    let order: [String]
    @Environment(\.theme) private var theme
    @Environment(\.surfaceLevel) private var level

    func body(content: Content) -> some View {
        let lifted = reorder.isLifted(id)
        content
            .background {
                if lifted {
                    PitonShape(.m, in: theme).fill(theme.surface(level.next))
                    PitonShape(.m, in: theme).stroke(theme.hairline)
                }
            }
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                reorder.measured(id, height: $0)
            }
            .offset(y: reorder.offset(id, in: order))
            // The lifted row stays under the pointer; only the others glide.
            .transaction { if lifted { $0.animation = nil } }
            .zIndex(lifted ? 1 : 0)
    }
}
