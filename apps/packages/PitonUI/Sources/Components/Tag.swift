import SwiftUI

/// A value chosen in a field, as a small filled shape with what it's of before it (`Project: app`), when that needs
/// saying. Pressing it runs `open`, its × `remove`. One that's only `offered` is a dashed outline with no ×: pressing it
/// takes it.
struct PitonTag<Trailing: View>: View {
    enum Form {
        case chosen(remove: () -> Void)
        case offered
    }

    /// What it's a value of; nil where the value says it all.
    let name: String?
    let value: String
    let form: Form
    let open: () -> Void
    /// After an offered one's value: how many it would leave, the key that takes it.
    @ViewBuilder let trailing: () -> Trailing
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.xs) {
            Button(action: open) {
                HStack(spacing: theme.space.xs) {
                    if let name { Text("\(name):").foregroundStyle(color.opacity(0.7)).fixedSize() }
                    Text(value).lineLimit(1).truncationMode(.tail)
                    trailing()
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusable(false)
            .accessibilityLabel([name, value].compactMap { $0 }.joined(separator: ": "))
            switch form {
            case .chosen(let remove):
                Button("Remove \(name ?? value)", systemImage: "xmark", action: remove)
                    .labelStyle(.iconOnly)
                    .buttonStyle(PitonButton(.bare))
                    .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .semibold))
                    .focusable(false)
            case .offered: EmptyView()
            }
        }
        .font(theme.typography.content(.footnote))
        .foregroundStyle(color)
        .padding(.horizontal, theme.space.s - 1)
        // One height, whatever is in it.
        .frame(height: theme.tagHeight)
        .pitonShape(.s, fill: fill, border: .clear, borderWidth: 0)
        .overlay {
            switch form {
            case .chosen: EmptyView()
            case .offered:
                PitonShape(.s, in: theme)
                    .stroke(theme.dim.opacity(0.5), style: StrokeStyle(lineWidth: theme.borderWidth, dash: [3, 2]))
                    .allowsHitTesting(false)
            }
        }
    }

    private var color: Color {
        switch form {
        case .chosen: theme.accent.fg
        case .offered: theme.secondary
        }
    }

    private var fill: Color {
        switch form {
        case .chosen: Role.accent.tint(theme)
        case .offered: .clear
        }
    }
}

extension Theme {
    /// A tag's height, and a line of the field that holds them.
    fileprivate var tagHeight: CGFloat { (typography.points(.footnote) * 1.8).rounded() }
}

extension PitonTag where Trailing == EmptyView {
    init(name: String?, value: String, open: @escaping () -> Void, remove: @escaping () -> Void) {
        self.init(name: name, value: value, form: .chosen(remove: remove), open: open) { EmptyView() }
    }
}

/// A search field whose tags sit before its text, on as many lines as they take: the text goes on after the last one, and
/// gets a line of its own when there's no room left. It has focus while `focus` is true.
struct PitonTagField<Tags: View, Trailing: View>: View {
    let placeholder: String
    @Binding var text: String
    var focus: FocusState<Bool>.Binding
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
        .pitonShape(
            .s, fill: theme.color("field.background"),
            border: focus.wrappedValue ? theme.color("field.focused.border.color") : theme.hairline
        )
        .contentShape(Rectangle())
        .onTapGesture { focus.wrappedValue = true }
    }
}
