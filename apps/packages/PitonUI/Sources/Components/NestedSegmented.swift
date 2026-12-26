import SwiftUI

/// A segment's symbol and small label, and what its tooltip says.
struct SegmentLabel {
    let title: String
    let systemImage: String
    var help: String?
}

/// A segmented switch (`PitonSegmented`'s look) with a switch inside one of its options: while that option (`nested`) is
/// chosen, its raised segment holds the inner switch in place of its label. Each segment is a symbol with a small label.
/// Without a `nested` option, or `innerOptions`, it's a plain switch of symbols.
struct PitonNestedSegmented<Value: Hashable, Inner: Hashable>: View {
    @Binding var selection: Value
    let options: [(Value, SegmentLabel)]
    let nested: Value?
    @Binding var inner: Inner
    let innerOptions: [(Inner, SegmentLabel)]
    @Environment(\.theme) private var theme

    private let inset: CGFloat = 2

    var body: some View {
        HStack(spacing: 2) {
            ForEach(options, id: \.0) { value, label in
                let chosen = value == selection
                if chosen, value == nested, !innerOptions.isEmpty {
                    innerSwitch
                        .padding(inset)
                        .background { raised(depth: 1) }
                } else {
                    segment(label, chosen: chosen, depth: 1) { selection = value }
                }
            }
        }
        .padding(inset)
        .pitonShape(.s, fill: theme.color("segmented.background"))
        // As wide as its labels, and every segment as tall as the tallest.
        .fixedSize()
        .animation(.snappy(duration: 0.15), value: selection)
        .animation(.snappy(duration: 0.15), value: inner)
    }

    private var innerSwitch: some View {
        HStack(spacing: 2) {
            ForEach(innerOptions, id: \.0) { value, label in
                segment(label, chosen: value == inner, depth: 3) { inner = value }
            }
        }
        .padding(inset)
        .background {
            PitonShape(radius: corner(depth: 2), in: theme).fill(theme.color("segmented.background"))
        }
    }

    private func segment(
        _ label: SegmentLabel, chosen: Bool, depth: Int, choose: @escaping () -> Void
    ) -> some View {
        Button(action: choose) {
            HStack(spacing: theme.space.xs) {
                Image(systemName: label.systemImage)
                    .font(.system(size: theme.typography.points(.footnote)))
                Text(label.title)
                    .font(theme.typography.content(.caption))
                    .lineLimit(1)
            }
            .foregroundStyle(chosen ? theme.color("segmented.selected.text.color") : theme.secondary)
            .padding(.vertical, theme.space.xs)
            .padding(.horizontal, theme.space.s)
            .frame(maxHeight: .infinity)
            .background { if chosen { raised(depth: depth) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(chosen ? .isSelected : [])
        // The click is the segment's.
        .pitonTooltip(label.help, tap: .containerTaps)
    }

    private func raised(depth: Int) -> some View {
        PitonShape(radius: corner(depth: depth), in: theme).fill(theme.color("segmented.selected.background"))
    }

    /// The corners of a shape `depth` insets inside the track, so nested corners stay parallel.
    private func corner(depth: Int) -> CGFloat { max(0, theme.corner(.s) - inset * CGFloat(depth)) }
}

extension PitonNestedSegmented where Inner == Value {
    /// The switch with none inside it.
    init(selection: Binding<Value>, options: [(Value, SegmentLabel)]) {
        self.init(selection: selection, options: options, nested: nil, inner: selection, innerOptions: [])
    }
}
