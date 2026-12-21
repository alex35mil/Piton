import PitonKit
import SwiftUI

/// Settings › Theme's token sections (`ThemeTokenSections`): every token the user can set, as the theme in use draws
/// it, one page subsection per area, the common tokens shown and the rest under Advanced. A row has the token's name and
/// summary, its value's control, Reset while this device's value is the user's, and the override's scope once it has
/// one. The color sections come last, after the Dark/Light switch (`PaletteSwitch`) that picks which palette's colors
/// they show; the page keeps the switch in sight once scrolled past (`pagePin`, `PitonPage.pinned`).
struct TokenSections: View {
    let store: Store
    let daemon: DaemonState
    @Binding var appearance: PitonKit.Appearance

    var body: some View {
        let model = ThemeTokenSections(daemon.theme, appearance: appearance)
        ForEach(model.sections) { section($0) }
        if !model.appearances.isEmpty {
            PaletteSwitch(choices: model.appearances, appearance: $appearance)
                .pagePin()
        }
        ForEach(model.colorSections) { section($0) }
    }

    private func section(_ section: ThemeTokenSections.Section) -> some View {
        PitonSection(section.title, anchor: section.title) {
            ForEach(section.basic) { TokenRow(store: store, row: $0) }
        } advanced: {
            ForEach(section.advanced) { TokenRow(store: store, row: $0) }
        }
    }

    /// The page subsections these sections add, in order.
    static func anchors(_ daemon: DaemonState?) -> [String] {
        guard let daemon else { return [] }
        let model = ThemeTokenSections(daemon.theme, appearance: .dark)
        return (model.sections + model.colorSections).map(\.title)
    }
}

/// The Dark/Light switch before the color sections: which palette's colors they show. It changes only the page.
struct PaletteSwitch: View {
    let choices: [ThemeTokenSections.Choice]
    @Binding var appearance: PitonKit.Appearance
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.m) {
            Text("Colors of")
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(theme.dim)
            PitonSegmented(
                selection: $appearance,
                options: choices.map { ($0.appearance, "\(Self.word($0.appearance)) · \($0.name)") }
            )
            .fixedSize()
            .accessibilityLabel("Colors shown")
        }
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
    @Environment(\.theme) private var theme

    var body: some View {
        // The scope column only once there's an override to scope: before, the control goes to the row's edge.
        PitonSettingRow(
            row.token.title, description: row.token.summary, notes: notes, elsewhere: elsewhere,
            trailing: .control(control),
            scope: row.override.map { override in { SettingReachMenu(store: store, setting: override) } })
    }

    @ViewBuilder private var control: some View {
        HStack(spacing: theme.space.s) {
            if row.isChanged {
                PitonRowAction(title: "Reset to Theme's Value", systemImage: PitonRowAction.resetSymbol) {
                    write(.null)
                }
            }
            TokenControl(type: row.token.tokenType, value: row.value, resolved: row.resolved?.string, save: write)
        }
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

/// A token's value as its type takes it: a color well, a number field, or a select of the names. An expression shows
/// as its text.
struct TokenControl: View {
    let type: TokenType
    let value: JSON?
    /// The color the theme resolves the token to: the swatch's while the value is an expression.
    let resolved: String?
    let save: (JSON) -> Void

    var body: some View {
        switch type {
        case .color:
            PitonColorWell(value: text, resolved: resolved) { if let value = type.parse($0) { save(value) } }
        case .fontWeight(let names), .keyword(let names):
            if names.contains(text) {
                PitonSelect(
                    selection: Binding(get: { text }, set: { if let value = type.parse($0) { save(value) } }),
                    options: names.map { ($0, $0.capitalized) })
            } else {
                field
            }
        case .length, .number, .fontFamily:
            field
        }
    }

    private var field: some View {
        TokenField(text: text, parse: type.parse(_:), save: save)
            .frame(width: 160)
    }

    /// The value as text: a number without a trailing `.0`, a font's first family, a name, or an expression.
    private var text: String {
        switch value {
        case .integer(let n)?: String(n)
        case .number(let n)? where n.rounded() == n && abs(n) < 1e15: String(Int64(n))
        case .number(let n)?: String(n)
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
