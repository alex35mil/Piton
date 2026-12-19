import SwiftUI

/// A hairline across the space it gets: across it (the default), or down it (`.vertical`), as between two panes.
struct PitonDivider: View {
    /// A rule between areas (`color.border`), or the fainter line between a panel's rows (`color.separator`).
    enum Weight {
        case rule, separator
    }

    var axis: Axis = .horizontal
    var weight: Weight = .rule
    @Environment(\.theme) private var theme

    var body: some View {
        let color =
            switch weight {
            case .rule: theme.hairline
            case .separator: theme.color("color.separator")
            }
        switch axis {
        case .horizontal: Rectangle().fill(color).frame(height: theme.borderWidth)
        case .vertical: Rectangle().fill(color).frame(width: theme.borderWidth)
        }
    }
}
