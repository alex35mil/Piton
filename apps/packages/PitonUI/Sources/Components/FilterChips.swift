import SwiftUI

/// Filter chips: one of a few filters chosen, side by side, each with an optional count. A chip in a role (Conflicts in
/// the warning role) shows its count in that role's color while it has any; one with a `symbol` always leads with it, in
/// its own color (a kind of flag). Use it above a list it filters, or to choose one of a few kinds. `wraps`: chips that
/// don't fit go on to the next line (a list of the user's own, of any length).
struct PitonFilterChips<Value: Hashable>: View {
    struct Chip {
        let value: Value
        let title: String
        var count: Int?
        var role: Role?
        var symbol: ChipSymbol?
    }

    struct ChipSymbol {
        let name: String
        let color: Color
    }

    @Binding var selection: Value
    let chips: [Chip]
    var wraps = false
    @Environment(\.theme) private var theme

    private var layout: AnyLayout {
        wraps
            ? AnyLayout(PitonFlow(spacing: theme.space.xs, lineSpacing: theme.space.xs))
            : AnyLayout(HStackLayout(spacing: theme.space.xs))
    }

    var body: some View {
        layout {
            ForEach(chips, id: \.value) { chip in
                let chosen = chip.value == selection
                Button {
                    selection = chip.value
                } label: {
                    HStack(spacing: theme.space.xs) {
                        if let symbol = chip.symbol {
                            Image(systemName: symbol.name).foregroundStyle(symbol.color).accessibilityHidden(true)
                        }
                        if let role = chip.role, (chip.count ?? 0) > 0 {
                            Image(systemName: role.symbol).foregroundStyle(role.colors(theme).fg)
                        }
                        Text(chip.title)
                        if let count = chip.count {
                            Text("\(count)")
                                .font(theme.typography.data(.settings(.detail)))
                                .foregroundStyle(countColor(chip, chosen: chosen))
                        }
                    }
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(chosen ? theme.text : theme.secondary)
                    .padding(.horizontal, theme.space.s)
                    .padding(.vertical, 3)
                    .pitonShape(
                        .s, fill: chosen ? theme.surface(.raised) : .clear,
                        border: chosen ? theme.hairline : .clear
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(chosen ? .isSelected : [])
            }
        }
        .animation(.snappy(duration: 0.15), value: selection)
    }

    private func countColor(_ chip: Chip, chosen: Bool) -> Color {
        if let role = chip.role, (chip.count ?? 0) > 0 { return role.colors(theme).fg }
        return chosen ? theme.secondary : theme.dim
    }
}
