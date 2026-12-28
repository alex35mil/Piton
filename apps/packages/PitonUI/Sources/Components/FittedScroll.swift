import SwiftUI

/// A scroll view as tall as its content, between `min` and `max`: a short list doesn't leave empty space, a long one
/// stops growing and scrolls. A plain `ScrollView` takes all the height it's offered, so it measures its content and
/// sizes itself to it. `min` and `max` are heights; `rowHeight(rows:)` turns a row count into one.
struct FittedScroll<Content: View>: View {
    var min: CGFloat
    /// Nil: all the height it's given.
    var max: CGFloat?
    /// Whether a scroller shows beside it: a picker's and a menu's lists don't (their selection shows where you are).
    var indicators: Bool = true
    @ViewBuilder var content: () -> Content
    @State private var contentHeight: CGFloat = 0

    var body: some View {
        ScrollView(showsIndicators: indicators) {
            content()
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height
                } action: {
                    contentHeight = $0
                }
        }
        .frame(height: max.map { Swift.min(Swift.max(contentHeight, min), $0) })
        .scrollBounceBehavior(.basedOnSize)
    }
}

/// The height of `rows` one-line list rows in the current theme: the body line plus a row's vertical padding. Two-line
/// rows are taller, so a list of them shows fewer at its maximum; the minimum and maximum are about how a list feels,
/// not exact counts.
struct RowMetrics {
    let theme: Theme
    var text: RowText = .list

    var row: CGFloat {
        let line = theme.typography.points(text.title) * 1.25
        return line + 2 * theme.length("row.padding.vertical")
    }

    func height(rows: Double) -> CGFloat { row * CGFloat(rows) }
}
