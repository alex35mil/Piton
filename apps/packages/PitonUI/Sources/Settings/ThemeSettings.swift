import PitonKit
import SwiftUI

/// Settings > Theme: how the apps look, in the subsections the daemon places its settings in. Appearance (the theme, light
/// or dark, and the palette for each), Fonts (the text and code fonts and the text size, with a preview), Font Files
/// (iPhone and iPad: fonts imported into the app), and Shape (the corners); then every other token of the theme in use as
/// a row per area, each with a page of its own (`TokenAreas`). Every value is the host's (`config.client.toml`), written
/// to the device section in effect here, with its scope at the row's end. Before the host has reported its settings, the
/// page says it isn't connected.
struct ThemeSettings: View {
    let store: Store

    var body: some View {
        if let daemon = store.daemon {
            PitonPage(settingsTitle(.theme, store), lead: SettingsSection.theme.lead) {
                if let error = daemon.settingsError {
                    PitonBanner(error, role: .danger, systemImage: "exclamationmark.triangle")
                }
                ColorSettings(store: store, daemon: daemon)
                FontSettings(store: store, daemon: daemon)
                #if os(iOS)
                    FontFilesSection()
                #endif
                ShapeSettings(store: store, daemon: daemon)
                TokenAreas(store: store, daemon: daemon)
            }
        } else {
            NotConnectedPage(section: .theme, store: store)
        }
    }
}

/// The host's value of a client setting, and writes to the section in effect on this device.
@MainActor
struct ClientValues {
    let store: Store
    let daemon: DaemonState

    func setting(_ key: String) -> Setting? { daemon.setting(.client, key) }

    func string(_ key: String) -> String? { setting(key)?.value.string }

    func integer(_ key: String) -> Int? {
        switch setting(key)?.value {
        case .integer(let value)?: Int(value)
        case .number(let value)?: Int(value.rounded())
        case .string?, .bool?, .array?, .object?, .null?, nil: nil
        }
    }

    func write(_ key: String, _ value: JSON) {
        Task { await store.setClientSetting(key, to: value) }
    }

    func set(_ key: String, _ value: JSON) async -> Bool {
        await store.setClientSetting(key, to: value)
    }
}

/// Appearance: the theme, light or dark, and the theme's palette for each appearance. Changing the theme drops the palette
/// choices, which name the old theme's palettes; choosing the theme's default palette removes the choice.
struct ColorSettings: View {
    let store: Store
    let daemon: DaemonState
    @Environment(\.theme) private var theme

    private static let themeKey = "appearance.theme"
    private static let modeKey = "appearance.mode"

    var body: some View {
        let values = ClientValues(store: store, daemon: daemon)
        if let themeSetting = values.setting(Self.themeKey) {
            PitonSection(placing: themeSetting, store: store) {
                if let error = daemon.theme.error {
                    PitonSettingRow(
                        "Theme Can't Be Used", description: "The apps keep the last theme they drew with.",
                        notes: [.warning(error)])
                }
                if !daemon.theme.contrast.isEmpty {
                    PitonSettingRow(
                        "Hard to Read", description: "Some colors may be hard to read.",
                        notes: daemon.theme.contrast.map { .note($0, .warning) })
                }
                PitonSettingRow<EmptyView, SettingReachMenu>(
                    themeSetting, store: store, trailing: .select(themeSelect(values)),
                    reset: { resetTheme(themeSetting, values) })
                if let mode = values.setting(Self.modeKey) {
                    PitonSettingRow<EmptyView, SettingReachMenu>(
                        mode, store: store, trailing: .select(modeSelect(values)))
                }
                paletteRow(.dark, values)
                paletteRow(.light, values)
            }
        }
    }

    private var themes: [ThemeSummary] { daemon.theme.themes }

    private func selected(_ values: ClientValues) -> ThemeSummary? {
        let id = values.string(Self.themeKey) ?? "piton"
        return themes.first { $0.id == id }
    }

    private func themeSelect(_ values: ClientValues) -> SettingSelect {
        SettingSelect(
            selection: Binding(
                get: { selected(values)?.id ?? "piton" },
                set: { id in
                    Task { await choose(id, values) }
                    return
                }),
            options: themes.map { ($0.id, $0.name) })
    }

    /// Chooses the theme `id`, dropping the palette choices first: they name the old theme's palettes.
    private func choose(_ id: String, _ values: ClientValues) async {
        for appearance in [PitonKit.Appearance.light, .dark] {
            let key = Self.paletteKey(appearance)
            if values.string(key) != nil { _ = await values.set(key, .null) }
        }
        _ = await values.set(Self.themeKey, id == "piton" ? .null : .string(id))
    }

    /// Puts the theme back, with the palette choices that name its palettes (`SettingRemoval.theme`).
    private func resetTheme(_ setting: Setting, _ values: ClientValues) {
        let palettes = [PitonKit.Appearance.light, .dark].compactMap { values.setting(Self.paletteKey($0)) }
        Task {
            for removal in SettingRemoval.theme(setting, palettes: palettes, on: ClientDevice.current) {
                guard await store.setSetting(.client, removal.key, to: .null, target: removal.target) else { return }
            }
        }
    }

    private func modeSelect(_ values: ClientValues) -> SettingSelect {
        SettingSelect(
            selection: Binding(
                get: { values.string(Self.modeKey).flatMap(AppearanceMode.init(rawValue:)) ?? .system },
                set: { values.write(Self.modeKey, $0 == .system ? .null : .string($0.rawValue)) }),
            options: [(AppearanceMode.system, "System"), (.light, "Light"), (.dark, "Dark")])
    }

    /// The palette row for `appearance`, shown when the theme has palettes for it.
    @ViewBuilder
    private func paletteRow(_ appearance: PitonKit.Appearance, _ values: ClientValues) -> some View {
        let key = Self.paletteKey(appearance)
        let options = selected(values)?.palettes.filter { $0.appearance == appearance } ?? []
        if let setting = values.setting(key), !options.isEmpty {
            PitonSettingRow<EmptyView, SettingReachMenu>(
                setting, store: store,
                trailing: .select(
                    SettingSelect(
                        selection: Binding(
                            get: { values.string(key) },
                            set: { values.write(key, $0.map(JSON.string) ?? .null) }),
                        options: [(String?.none, "Theme's Default")] + options.map { (String?.some($0.id), $0.name) })))
        }
    }

    private static func paletteKey(_ appearance: PitonKit.Appearance) -> String {
        switch appearance {
        case .light: "appearance.light_palette"
        case .dark: "appearance.dark_palette"
        }
    }
}

/// Shape: the corner style, and under Advanced each size of the style in effect (a chamfer's cut or a rounded corner's
/// radius), each starting from the theme's size until set. Switching style shows the other style's sizes.
struct ShapeSettings: View {
    let store: Store
    let daemon: DaemonState
    @Environment(\.theme) private var theme

    private static let styleKey = "appearance.tokens.\"shape.corner\""

    var body: some View {
        let values = ClientValues(store: store, daemon: daemon)
        if let style = values.setting(Self.styleKey) {
            PitonSection(placing: style, store: store) {
                PitonSettingRow<EmptyView, SettingReachMenu>(
                    style, store: store, trailing: .select(styleSelect(values)))
            } advanced: {
                ForEach(CornerSize.allCases, id: \.self) { size in
                    if let setting = values.setting(Self.sizeKey(size, theme.cornerStyle)),
                        let amount = setting.valueType.amount
                    {
                        PitonSettingRow(
                            setting, store: store, description: Self.detail(size),
                            trailing: .number(setting.title, value: sizeBinding(size, values), amount: amount),
                            resetTitle: "Reset to Theme's Size")
                    }
                }
            }
        }
    }

    private func styleSelect(_ values: ClientValues) -> SettingSelect {
        SettingSelect(
            selection: Binding(
                get: { values.string(Self.styleKey) },
                set: { values.write(Self.styleKey, $0.map(JSON.string) ?? .null) }),
            options: [(String?.none, "Theme's Default"), ("chamfer", "Chamfered"), ("round", "Rounded")])
    }

    /// The size in the style in effect: the theme's until set.
    private func sizeBinding(_ size: CornerSize, _ values: ClientValues) -> Binding<Int> {
        let key = Self.sizeKey(size, theme.cornerStyle)
        return Binding(
            get: { values.integer(key) ?? Int(theme.corner(size, of: theme.cornerStyle).rounded()) },
            set: { values.write(key, .integer(Int64($0))) })
    }

    /// The override of `size` in `style`: `appearance.tokens."corner.round.m"`.
    private static func sizeKey(_ size: CornerSize, _ style: CornerStyle) -> String {
        "appearance.tokens.\"\(size.token(in: style))\""
    }

    private static func detail(_ size: CornerSize) -> String {
        switch size {
        case .s: "Buttons, fields, the composer."
        case .m: "The command palette."
        case .l: "Cards, messages, tool calls."
        }
    }
}
