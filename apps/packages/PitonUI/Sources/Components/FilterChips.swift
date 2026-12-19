import SwiftUI

/// Filter chips: one of a few filters chosen, side by side, each with an optional count. A chip in a role (Conflicts in
/// the warning role) shows its count in that role's color while it has any. Use it above a list it filters.
struct PitonFilterChips<Value: Hashable>: View {
    struct Chip {
        let value: Value
        let title: String
        var count: Int?
        var role: Role?
    }

    @Binding var selection: Value
    let chips: [Chip]
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.xs) {
            ForEach(chips, id: \.value) { chip in
                let chosen = chip.value == selection
                Button {
                    selection = chip.value
                } label: {
                    HStack(spacing: theme.space.xs) {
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
