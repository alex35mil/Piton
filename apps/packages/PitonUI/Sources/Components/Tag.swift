import SwiftUI

/// A value chosen in a field, as a small filled shape with what it's of before it (`Project: app`), when that needs
/// saying. Pressing it runs `open`, its × `remove`.
struct PitonTag: View {
    /// What it's a value of; nil where the value says it all.
    let name: String?
    let value: String
    let open: () -> Void
    let remove: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.xs) {
            Button(action: open) {
                HStack(spacing: theme.space.xs) {
                    if let name { Text("\(name):").foregroundStyle(theme.accent.fg.opacity(0.7)).fixedSize() }
                    Text(value).lineLimit(1).truncationMode(.tail)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusable(false)
            .accessibilityLabel([name, value].compactMap { $0 }.joined(separator: ": "))
            Button("Remove \(name ?? value)", systemImage: "xmark", action: remove)
                .labelStyle(.iconOnly)
                .buttonStyle(PitonButton(.bare))
                .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .semibold))
                .focusable(false)
        }
        .font(theme.typography.content(.footnote))
        .foregroundStyle(theme.accent.fg)
        .padding(.horizontal, theme.space.s - 1)
        // One height, whatever is in it.
        .frame(height: theme.tagHeight)
        .pitonShape(.s, fill: Role.accent.tint(theme), border: .clear, borderWidth: 0)
    }
}

extension Theme {
    /// A tag's height, and a line of the field that holds them.
    fileprivate var tagHeight: CGFloat { (typography.points(.footnote) * 1.8).rounded() }
}

/// A search field whose tags sit before its text, on as many lines as they take: the text goes on after the last one, and
/// gets a line of its own when there's no room left. It has focus while `focus` is true.
struct PitonTagField<Tags: View, Trailing: View>: View {
    let placeholder: String
    @Binding var text: String
    var focus: FocusState<Bool>.Binding
    /// A press on the field beside its text: it's to take the focus.
    let press: () -> Void
    @ViewBuilder let tags: () -> Tags
    /// At its trailing end, beside the first line.
    @ViewBuilder let trailing: () -> Trailing
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(alignment: .top, spacing: theme.space.xs) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(theme.dim)
                .frame(height: theme.tagHeight)
                .padding(.trailing, theme.space.xs)
                .allowsHitTesting(false)
            // Room to type in, when it is typed in: until then a full line of tags has no empty one under it.
            PitonFlow(
                spacing: theme.space.xs, lineSpacing: theme.space.xs,
                lastFills: focus.wrappedValue || !text.isEmpty ? 48 : 0
            ) {
                tags()
                TextField("", text: $text, prompt: nil)
                    .textFieldStyle(.plain)
                    .foregroundStyle(theme.text)
                    .focused(focus)
                    .drawnPlaceholder(placeholder, shown: text.isEmpty)
                    .font(theme.typography.content(.callout))
                    .frame(height: theme.tagHeight)
            }
            trailing().frame(height: theme.tagHeight)
        }
        .padding(.leading, theme.space.s + 2)
        .padding(.trailing, theme.space.xs)
        .padding(.vertical, theme.space.xs)
        // A button, not a tap gesture: in the window's sidebar the gesture never hears the click. In front of the
        // field's fill, which would take it.
        .background {
            Button(action: press) { Color.clear.contentShape(Rectangle()) }
                .buttonStyle(.plain)
                .focusable(false)
                .accessibilityHidden(true)
        }
        .fieldSurface(focused: focus.wrappedValue, padded: false)
    }
}
