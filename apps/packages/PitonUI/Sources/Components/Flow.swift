import SwiftUI

/// Views side by side over the whole width, each as wide as its content plus an equal share of what's left, so a short one
/// (a count) leaves its room to a longer one (a name). When they don't fit, each gives up the same part of its width.
struct PitonFillRow: Layout {
    var spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let ideal = subviews.map { $0.sizeThatFits(.unspecified) }
        let gaps = spacing * CGFloat(max(subviews.count - 1, 0))
        let natural = ideal.map(\.width).reduce(0, +) + gaps
        let width = proposal.width.map { $0.isFinite ? $0 : natural } ?? natural
        return CGSize(width: width, height: ideal.map(\.height).max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let ideal = subviews.map { $0.sizeThatFits(.unspecified).width }
        var x = bounds.minX
        let room = bounds.width - spacing * CGFloat(max(subviews.count - 1, 0))
        for (view, width) in zip(subviews, Self.widths(ideal, room: room)) {
            view.place(
                at: CGPoint(x: x, y: bounds.minY), proposal: ProposedViewSize(width: width, height: bounds.height))
            x += width + spacing
        }
    }

    static func widths(_ ideal: [CGFloat], room: CGFloat) -> [CGFloat] {
        let total = ideal.reduce(0, +)
        guard total > 0 else { return ideal }
        guard total <= room else { return ideal.map { $0 * max(room, 0) / total } }
        let share = (room - total) / CGFloat(ideal.count)
        return ideal.map { $0 + share }
    }
}

/// Views in reading order, wrapping onto the next line when the width runs out: a cloud of badges. A view wider than
/// the whole width gets its own line and is offered that width (a badge then cuts its text).
struct PitonFlow: Layout {
    var spacing: CGFloat
    var lineSpacing: CGFloat
    /// The last view takes what's left of its line, when that's at least this much, else a line of its own: a field after
    /// its tags. Nil: it's as the others.
    var lastFills: CGFloat?

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let lines = lines(width: proposal.width ?? .infinity, subviews: subviews)
        let width = lines.map(\.width).max() ?? 0
        let height = lines.map(\.height).reduce(0, +) + lineSpacing * CGFloat(max(lines.count - 1, 0))
        // One whose last view fills takes all the width there is.
        if lastFills != nil, let offered = proposal.width { return CGSize(width: offered, height: height) }
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for line in lines(width: bounds.width, subviews: subviews) {
            var x = bounds.minX
            for item in line.items {
                subviews[item.index].place(
                    at: CGPoint(x: x, y: y + (line.height - item.size.height) / 2), anchor: .topLeading,
                    proposal: ProposedViewSize(item.size))
                x += item.size.width + spacing
            }
            y += line.height + lineSpacing
        }
    }

    private struct Item {
        let index: Int
        let size: CGSize
    }

    private struct Line {
        var items: [Item] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    /// The subviews split into lines no wider than `width`, each at its ideal size, capped at `width`.
    private func lines(width: CGFloat, subviews: Subviews) -> [Line] {
        var lines: [Line] = []
        var line = Line()
        for index in subviews.indices {
            var ideal = subviews[index].sizeThatFits(.unspecified)
            if let least = lastFills, index == subviews.indices.last {
                let left = line.items.isEmpty ? width : width - line.width - spacing
                ideal.width = width.isFinite ? (left >= least ? left : width) : least
            }
            let size =
                ideal.width > width
                ? subviews[index].sizeThatFits(ProposedViewSize(width: width, height: nil)) : ideal
            let needed = line.items.isEmpty ? size.width : line.width + spacing + size.width
            if !line.items.isEmpty, needed > width {
                lines.append(line)
                line = Line()
            }
            line.width = line.items.isEmpty ? size.width : line.width + spacing + size.width
            line.height = max(line.height, size.height)
            line.items.append(Item(index: index, size: size))
        }
        if !line.items.isEmpty { lines.append(line) }
        return lines
    }
}
