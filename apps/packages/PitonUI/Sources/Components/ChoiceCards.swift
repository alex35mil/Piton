import SwiftUI

/// One of `PitonChoiceCards`' choices. `badge` marks something about it (the one in use now).
struct ChoiceCard<Value: Hashable>: Identifiable {
    let value: Value
    let title: String
    let description: String
    let symbol: PitonSymbol
    var badge: String?

    var id: Value { value }
}

/// Choose one of a few things that each need explaining, side by side: a large card per choice with its symbol, title,
/// and description, the chosen one outlined and washed in the accent. For a choice with consequences; a setting's
/// values are a `PitonSelect`'s or a `PitonSegmented`'s. The arrow keys move between them while it has focus, which it
/// takes when it appears with `focusOnAppear` (a dialog's first question).
struct PitonChoiceCards<Value: Hashable>: View {
    let label: String
    @Binding var selection: Value
    let choices: [ChoiceCard<Value>]
    var focusOnAppear = false
    @FocusState private var focused: Bool
    @Environment(\.theme) private var theme

    init(_ label: String, selection: Binding<Value>, choices: [ChoiceCard<Value>], focusOnAppear: Bool = false) {
        self.label = label
        _selection = selection
        self.choices = choices
        self.focusOnAppear = focusOnAppear
    }

    var body: some View {
        HStack(spacing: theme.space.s) {
            ForEach(choices) { choice in
                let chosen = choice.value == selection
                Button {
                    selection = choice.value
                } label: {
                    card(choice, chosen: chosen)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(chosen ? .isSelected : [])
            }
        }
        // As tall as the tallest, all of them.
        .fixedSize(horizontal: false, vertical: true)
        .focusable()
        .focused($focused)
        .focusEffectDisabled()
        .onKeyPress(.leftArrow) { move(-1) }
        .onKeyPress(.rightArrow) { move(1) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
        .task {
            guard focusOnAppear else { return }
            // The cards join the window a moment after they appear.
            await Task.yield()
            focused = true
        }
    }

    private func card(_ choice: ChoiceCard<Value>, chosen: Bool) -> some View {
        let symbolSize = theme.typography.points(.settings(.text)) * 1.5
        return VStack(alignment: .leading, spacing: theme.space.s) {
            HStack(alignment: .top) {
                choice.symbol.view(size: symbolSize, weight: .light)
                    // One height for every card's, standing on one line: symbols differ in height, and the titles
                    // under them line up.
                    .frame(height: symbolSize, alignment: .bottom)
                    .foregroundStyle(chosen ? theme.accent.fg : theme.secondary)
                Spacer(minLength: theme.space.s)
                if let badge = choice.badge { PitonBadge(badge) }
            }
            Text(choice.title)
                .font(theme.typography.content(.settings(.text)).weight(.semibold))
                .foregroundStyle(theme.text)
            Text(choice.description)
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(theme.space.m)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .pitonShape(.l, fill: chosen ? Role.accent.tint(theme) : .clear, border: chosen ? theme.accent.fg : nil)
        .contentShape(PitonShape(.l, in: theme))
    }

    private func move(_ step: Int) -> KeyPress.Result {
        guard let index = choices.firstIndex(where: { $0.value == selection }) else { return .ignored }
        let next = index + step
        if choices.indices.contains(next) { selection = choices[next].value }
        return .handled
    }
}
