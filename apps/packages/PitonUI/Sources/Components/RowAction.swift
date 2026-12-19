import SwiftUI

/// A row's small action as a filled square symbol that fills its square (no hover effect): dim, its role's color when
/// it matters. Settings rows' Add, Remove, Reset, and a draft's Confirm (a Keyboard shortcut's, a list editor's entry)
/// are these, so they look the same everywhere.
struct PitonRowAction: View {
    let title: String
    let systemImage: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            RowActionIcon(symbol: systemImage)
        }
        .buttonStyle(.plain)
        .pitonTooltip(title, tap: .containerTaps)
        .accessibilityLabel(title)
    }

    /// The side of its square.
    static let size: CGFloat = 26

    static let addSymbol = "plus.square.fill"
    static let removeSymbol = "xmark.square.fill"
    static let confirmSymbol = "checkmark.square.fill"
    static let resetSymbol = "arrow.counterclockwise.square.fill"
}

/// A row action's symbol alone, for a button that wraps it with more (a context menu, a swipe): sized to fill the
/// action's square, dimmed while disabled.
struct RowActionIcon: View {
    let symbol: String
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        Image(systemName: symbol)
            .resizable()
            .scaledToFit()
            .frame(width: PitonRowAction.glyph, height: PitonRowAction.glyph)
            .foregroundStyle(theme.dim)
            .opacity(isEnabled ? 1 : 0.4)
            .frame(width: PitonRowAction.size, height: PitonRowAction.size)
            .contentShape(Rectangle())
    }
}

extension PitonRowAction {
    /// The symbol's side: most of the square, with room around it.
    static let glyph: CGFloat = 17
}
