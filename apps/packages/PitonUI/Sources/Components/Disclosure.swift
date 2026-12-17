import SwiftUI

/// A fold's toggle: a chevron that turns from right to down as it opens, the label, and an optional count at the
/// trailing edge (`Advanced  3`), in the dim color. A click or tap folds or unfolds; its owner shows the content below
/// it while `isExpanded`, where that content belongs (inside a card, inside a section's panel), and animates it when it
/// wants to: only the chevron's turn is animated here, so a fold in the conversation doesn't animate its list. The label keeps its own
/// font and color when it sets them (`SectionLabel`); otherwise it takes `size` and the dim color. `insets` pad it inside
/// what takes the click: a row's padding (a section's Advanced row) is clickable too.
struct PitonDisclosure<Label: View>: View {
    @Binding var isExpanded: Bool
    /// The text size the label is set in: the chevron's size follows it.
    var size: TextSize
    var count: Int?
    var insets: EdgeInsets
    @ViewBuilder var label: () -> Label
    @Environment(\.theme) private var theme

    init(
        isExpanded: Binding<Bool>, size: TextSize = .label, count: Int? = nil, insets: EdgeInsets = EdgeInsets(),
        @ViewBuilder label: @escaping () -> Label
    ) {
        _isExpanded = isExpanded
        self.size = size
        self.count = count
        self.insets = insets
        self.label = label
    }

    var body: some View {
        Button {
            isExpanded.toggle()
        } label: {
            HStack(spacing: theme.space.xs + 2) {
                Image(systemName: "chevron.right")
                    .font(.system(size: theme.typography.points(size) * 0.9, weight: .semibold))
                    .rotationEffect(.degrees(isExpanded ? 90 : 0))
                    .animation(.easeOut(duration: 0.15), value: isExpanded)
                label()
                if let count {
                    Spacer(minLength: theme.space.s)
                    Text("\(count)").monospacedDigit()
                }
            }
            .font(theme.typography.content(size))
            .foregroundStyle(theme.dim)
            .padding(insets)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")
    }
}
