import SwiftUI

/// Choose one of a few options side by side: the chosen one tinted and outlined on the track. Use it in place of a
/// segmented `Picker`; `options` pairs each value with its title.
struct PitonSegmented<Value: Hashable>: View {
    @Binding var selection: Value
    let options: [(Value, String)]
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        let inset: CGFloat = 2
        let selectedCorner = max(0, theme.corner(.s) - inset)
        HStack(spacing: 2) {
            ForEach(options, id: \.0) { value, title in
                let chosen = value == selection
                Button {
                    selection = value
                } label: {
                    SegmentTitle(title: title, font: theme.typography.content(.footnote), chosen: chosen)
                        .foregroundStyle(chosen ? theme.color("segmented.selected.text.color") : theme.secondary)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, theme.space.xs)
                        .padding(.horizontal, theme.space.s)
                        .background { if chosen { ChosenSegment(corner: selectedCorner) } }
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(chosen ? .isSelected : [])
            }
        }
        .padding(inset)
        .pitonShape(.s, fill: theme.color("segmented.background"))
        .opacity(isEnabled ? 1 : theme.control.disabled)
        .animation(.snappy(duration: 0.15), value: selection)
    }
}

/// What marks the chosen segment of a segmented switch: its tint and outline.
struct ChosenSegment: View {
    let corner: CGFloat
    @Environment(\.theme) private var theme

    var body: some View {
        let shape = PitonShape(radius: corner, in: theme)
        shape
            .fill(theme.color("segmented.selected.background"))
            .overlay {
                shape.strokeBorder(theme.color("segmented.selected.border.color"), lineWidth: theme.borderWidth)
            }
    }
}

/// A segment's title, heavier while chosen. It always has the heavier one's room, so choosing another moves nothing.
struct SegmentTitle: View {
    let title: String
    let font: Font
    let chosen: Bool

    var body: some View {
        Text(title)
            .font(font.weight(.semibold))
            .hidden()
            .accessibilityHidden(true)
            .overlay { Text(title).font(chosen ? font.weight(.semibold) : font) }
            .lineLimit(1)
    }
}
