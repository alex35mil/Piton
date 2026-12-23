import PitonKit
import SwiftUI

/// Settings › Appearance's areas of tokens (`ThemeTokenSections`): every token the user can set, as the theme in use draws it,
/// a row per area that opens the area's page (`TokenAreaPage`): the sizes and names, then the colors.
struct TokenAreas: View {
    let store: Store
    let daemon: DaemonState
    /// The palette whose colors the color pages show, kept from one page to the next; nil until chosen: the one in use.
    @State private var shown: PitonKit.Appearance?

    var body: some View {
        // The areas are the same for either palette.
        let model = ThemeTokenSections(daemon.theme, appearance: .dark)
        areas("Sizes and Layout", model.sections)
        areas("Colors", model.colorSections)
    }

    @ViewBuilder private func areas(_ title: String, _ sections: [ThemeTokenSections.Section]) -> some View {
        if !sections.isEmpty {
            PitonSection(title) {
                ForEach(sections) { section in
                    PitonSettingRow(
                        section.title,
                        trailing: .page(nil) {
                            AnyView(TokenAreaPage(store: store, area: section.title, shown: $shown))
                        })
                }
            }
        }
    }
}

/// One area's tokens: the common ones shown and the rest under Advanced. A row has the token's name and summary, its
/// value's control, Reset while this device's value is the user's, and the override's scope once it has one. A color
/// area has the Dark/Light switch (`PaletteSwitch`) in the page's head, when the theme has a palette for each.
struct TokenAreaPage: View {
    let store: Store
    /// The area's title: its section in the theme in use, whichever that becomes.
    let area: String
    @Binding var shown: PitonKit.Appearance?
    @State private var system = SystemAppearance.shared

    var body: some View {
        if let state = store.daemon?.theme {
            let appearance = Binding(
                get: { shown ?? ThemeTokenSections.initial(state.resolved, systemAppearance: system.appearance) },
                set: { shown = $0 })
            let model = ThemeTokenSections(state, appearance: appearance.wrappedValue)
            if let colors = model.colorSections.first(where: { $0.title == area }), !model.appearances.isEmpty {
                PitonPage(area) {
                    PaletteSwitch(choices: model.appearances, appearance: appearance)
                } content: {
                    tokens(colors)
                }
            } else {
                PitonPage(area) {
                    if let section = (model.sections + model.colorSections).first(where: { $0.title == area }) {
                        tokens(section)
                    }
                }
            }
        } else {
            NotConnectedPage(section: .appearance, store: store)
        }
    }

    private func tokens(_ section: ThemeTokenSections.Section) -> some View {
        PitonSection {
            ForEach(section.basic) { TokenRow(store: store, row: $0) }
        } advanced: {
            ForEach(section.advanced) { TokenRow(store: store, row: $0) }
        }
    }
}

/// The Dark/Light switch over a page of colors: which palette's they are. It changes only the pages.
struct PaletteSwitch: View {
    let choices: [ThemeTokenSections.Choice]
    @Binding var appearance: PitonKit.Appearance
    @Environment(\.theme) private var theme

    var body: some View {
        // Stacked, at the page's width, where the two don't fit side by side.
        ViewThatFits(in: .horizontal) {
            HStack(spacing: theme.space.m) {
                label
                segments.fixedSize()
            }
            VStack(alignment: .leading, spacing: theme.space.xs) {
                label
                segments
            }
        }
    }

    private var label: some View {
        Text("Colors of")
            .font(theme.typography.content(.settings(.detail)))
            .foregroundStyle(theme.dim)
    }

    private var segments: some View {
        PitonSegmented(
            selection: $appearance,
            options: choices.map { ($0.appearance, "\(Self.word($0.appearance)) · \($0.name)") }
        )
        .accessibilityLabel("Colors shown")
    }

    private static func word(_ appearance: PitonKit.Appearance) -> String {
        switch appearance {
        case .dark: "Dark"
        case .light: "Light"
        }
    }
}

/// One token's row: its control, Reset, and its scope.
private struct TokenRow: View {
    let store: Store
    let row: ThemeTokenSections.Row

    var body: some View {
        let control = TokenControl(
            label: row.token.title, type: row.token.tokenType, value: row.value, resolved: row.resolved?.string,
            save: write)
        // The scope column only once there's an override to scope: before, the control goes to the row's edge.
        PitonSettingRow(
            row.token.title, description: row.token.summary, notes: notes, elsewhere: elsewhere,
            trailing: control.trailing,
            reset: row.isChanged
                ? SettingReset(title: "Reset to Theme's Value", onRow: true) { write(.null) } : nil,
            scope: row.override.map { SettingRowScope($0, store: store) })
    }

    /// Other devices' values, as every client setting's row shows them.
    private var elsewhere: [(symbol: PitonSymbol, value: String)] {
        guard let override = row.override else { return [] }
        return SettingReach(override, on: ClientDevice.current).elsewhere.map {
            (symbol: SettingReachMenu.symbol(.section($0.section)), value: override.valueType.text($0.value))
        }
    }

    /// The theme in use's own value for a non-color token wins over every theme's: say so.
    private var notes: [SettingNote] {
        guard let own = row.themeOverride, own.value != .null else { return [] }
        return [.note("This theme sets its own: \(own.valueType.text(own.value)). It wins.", .warning)]
    }

    private func write(_ value: JSON) {
        Task { await store.setClientSetting(row.key, to: value) }
    }
}

/// A token's value as its type takes it: a color well or a stepper; a name is a select (`trailing`). An expression shows
/// as its text in a field.
struct TokenControl: View {
    /// The token's name, for VoiceOver.
    let label: String
    let type: TokenType
    let value: JSON?
    /// The color the theme resolves the token to: the swatch's while the value is an expression.
    let resolved: String?
    let save: (JSON) -> Void
    @Environment(\.settingControlPlace) private var place

    /// How a row takes it: a name is a select; a field or a color well is wide.
    var trailing: SettingTrailing<TokenControl> {
        switch type {
        case .fontWeight(let names), .keyword(let names):
            names.contains(text)
                ? .select(
                    SettingSelect(
                        selection: Binding(
                            get: { text }, set: { if let value = type.parse($0) { save(value) } }),
                        options: names.map { ($0, $0.capitalized) }))
                : .wide(self, value: .text(text))
        case .color:
            .wide(
                self,
                value: .color(
                    text,
                    (ThemeColor(hex: text) ?? resolved.flatMap(ThemeColor.init(hex:))).map(PitonColorWell.color)))
        case .length(let amount), .number(let amount):
            .wide(self, value: .text(number.map(amount.text) ?? text))
        case .fontFamily:
            .wide(self, value: .text(text))
        }
    }

    var body: some View {
        switch type {
        case .color:
            PitonColorWell(value: text, resolved: resolved) { if let value = type.parse($0) { save(value) } }
        case .length(let amount), .number(let amount):
            if let number {
                PitonStepper(
                    label,
                    value: Binding(
                        get: { number },
                        set: { if let value = type.parse(SettingAmount.digits($0)) { save(value) } }),
                    amount: amount,
                    other: { text in
                        guard let value = type.parse(text) else { return false }
                        save(value)
                        return true
                    })
            } else {
                field
            }
        case .fontFamily, .fontWeight, .keyword:
            field
        }
    }

    /// The value as a number; nil for an expression.
    private var number: Double? {
        switch value {
        case .integer(let n)?: Double(n)
        case .number(let n)?: n
        case .string?, .array?, .null?, .bool?, .object?, nil: nil
        }
    }

    private var field: some View {
        TokenField(text: text, parse: type.parse(_:), save: save)
            .frame(width: fieldWidth)
    }

    private var fieldWidth: CGFloat? {
        switch place {
        case .row: 160
        case .page: nil
        }
    }

    /// The value as text: a number without a trailing `.0`, a font's first family, a name, or an expression.
    private var text: String {
        switch value {
        case .integer(let n)?: String(n)
        case .number(let n)?: SettingAmount.digits(n)
        case .string(let s)?: s
        case .array(let items)?: items.first?.string ?? ""
        case .null?, .bool?, .object?, nil: ""
        }
    }
}

/// A token value typed in a field, saved on Return: a half-typed value never reaches the host.
private struct TokenField: View {
    let text: String
    let parse: (String) -> JSON?
    let save: (JSON) -> Void
    @State private var draft = ""

    var body: some View {
        PitonTextField("Value", text: $draft, mono: true)
            .onSubmit {
                if draft != text, let value = parse(draft) { save(value) }
            }
            .onAppear { draft = text }
            .onChange(of: text) { _, new in draft = new }
    }
}
