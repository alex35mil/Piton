import SwiftUI

/// A setting chosen from a few values: what a row shows for it, and its options. A regular row draws it as a dropdown
/// (`SettingSelectMenu`); a compact one shows its value, and its page lists the options (`SettingSelectChoices`), with
/// room for what each does.
struct SettingSelect {
    struct Option: Identifiable {
        let id: Int
        let title: String
        let description: String?
        let symbol: ColoredSymbol?
        let chosen: Bool
        let choose: () -> Void
    }

    /// What it chooses, when its row or entry has more than one select (a preset's option).
    let title: String?
    /// The value in effect, in words.
    let label: String
    let options: [Option]
    let isEnabled: Bool
    /// Whether a choice is being saved: the dropdown has a spinner beside it.
    let saving: Bool

    init<Value: Hashable>(
        title: String? = nil, selection: Binding<Value>, options: [SelectOption<Value>], label: String? = nil,
        isEnabled: Bool = true, saving: Bool = false
    ) {
        self.title = title
        self.label = label ?? options.first { $0.value == selection.wrappedValue }?.title ?? ""
        self.options = options.enumerated().map { index, option in
            Option(
                id: index, title: option.title, description: option.description,
                symbol: option.symbol, chosen: option.value == selection.wrappedValue,
                choose: { selection.wrappedValue = option.value })
        }
        self.isEnabled = isEnabled
        self.saving = saving
    }

    init<Value: Hashable>(selection: Binding<Value>, options: [(Value, String)]) {
        self.init(selection: selection, options: options.map { SelectOption(value: $0.0, title: $0.1) })
    }
}

/// A setting's select as a dropdown, named by its title when it has one (`Login: Token`).
struct SettingSelectMenu: View {
    let select: SettingSelect
    /// Shows the chosen option's symbol instead of words.
    var symbolOnly = false
    @Environment(\.theme) private var theme

    private var label: SelectLabel {
        let text = select.title.map { "\($0): \(select.label)" } ?? select.label
        guard symbolOnly, let symbol = select.options.first(where: \.chosen)?.symbol else { return .text(text) }
        return .symbol(symbol, name: text)
    }

    var body: some View {
        HStack(spacing: theme.space.s) {
            if select.saving { PitonSpinner(.inline, tone: .accent, label: "Saving") }
            PitonSelect(
                selection: Binding(
                    get: { select.options.first(where: \.chosen)?.id },
                    set: { id in select.options.first { $0.id == id }?.choose() }),
                options: .given(
                    select.options.map {
                        SelectOption(
                            value: Optional($0.id), title: $0.title, description: $0.description, symbol: $0.symbol)
                    }),
                label: label, look: .field,
                title: select.title
            )
            .disabled(!select.isEnabled)
        }
    }
}

/// A setting's select as rows in a section: every option with what it does, the chosen one checked.
struct SettingSelectChoices: View {
    let select: SettingSelect

    var body: some View {
        ForEach(select.options) { option in
            PitonSettingRow(
                option.title, description: option.description, symbol: option.symbol.map { .system($0.name) },
                trailing: SettingTrailing<EmptyView>.choice(chosen: option.chosen) {
                    if !option.chosen { option.choose() }
                }
            )
            .symbolColor(option.symbol?.color)
            .disabled(!select.isEnabled)
        }
    }
}
