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
    /// Moves it by the keys (`FittedScrollKeys`).
    var keys: FittedScrollKeys?
    @ViewBuilder var content: () -> Content
    @State private var contentHeight: CGFloat = 0
    @State private var position = ScrollPosition(edge: .top)

    var body: some View {
        ScrollView(showsIndicators: indicators) {
            content()
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height
                } action: {
                    contentHeight = $0
                }
        }
        .scrollPosition($position)
        .onScrollGeometryChange(for: FittedScrollKeys.Shown.self) {
            .init(top: $0.contentOffset.y, height: $0.containerSize.height, content: $0.contentSize.height)
        } action: { _, shown in
            keys?.shown = shown
        }
        .onChange(of: keys?.wanted) { _, wanted in
            if let wanted { withAnimation(.easeOut(duration: 0.12)) { position.scrollTo(y: wanted) } }
        }
        .frame(height: max.map { Swift.min(Swift.max(contentHeight, min), $0) })
        .scrollBounceBehavior(.basedOnSize)
    }
}

/// Scrolls a `FittedScroll` by ↑ ↓ and Page Up and Page Down, for a view around it that has the focus.
@MainActor
@Observable
final class FittedScrollKeys {
    struct Shown: Equatable {
        var top: CGFloat = 0
        var height: CGFloat = 0
        var content: CGFloat = 0
    }

    @ObservationIgnored fileprivate var shown = Shown() {
        didSet { if let wanted, abs(shown.top - wanted) < 1 { self.wanted = nil } }
    }
    /// Where a key scrolls to, until it's there.
    fileprivate private(set) var wanted: CGFloat?

    static let keys: Set<KeyEquivalent> = [.upArrow, .downArrow, .pageUp, .pageDown]

    /// Whether `key` is one of its, with something to scroll.
    func press(_ key: KeyEquivalent) -> Bool {
        guard shown.content > shown.height + 0.5 else { return false }
        let step: CGFloat =
            switch key {
            case .upArrow: -60
            case .downArrow: 60
            case .pageUp: -shown.height * 0.9
            case .pageDown: shown.height * 0.9
            default: 0
            }
        guard step != 0 else { return false }
        let target = min(max((wanted ?? shown.top) + step, 0), shown.content - shown.height)
        if abs(target - shown.top) >= 1 { wanted = target }
        return true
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
