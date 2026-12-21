import PitonKit
import SwiftUI

/// Settings > Theme: how the apps look, in the subsections the daemon places its settings in. Colors (the theme, light
/// or dark, and the palette for each), Fonts (the text and code fonts and the text size, with a preview), Font Files
/// (iPhone and iPad: fonts imported into the app), and Shape (the corners); then every other token of the theme in use,
/// by area, its colors last (`TokenSections`). Every value is the host's (`config.client.toml`), written to the device
/// section in effect here, with its scope at the row's end. The Dark/Light switch before the color sections picks which
/// palette's colors they show: it opens on the one in use, changes only the page, and stays in sight once scrolled
/// past. Before the host has reported its settings, the page says it isn't connected.
struct ThemeSettings: View {
    let store: Store
    @Binding var subsection: String?
    var chips = false
    /// The palette whose colors the token sections show; nil until chosen: the one in use.
    @State private var shown: PitonKit.Appearance?
    @State private var system = SystemAppearance.shared
    @Environment(\.theme) private var theme

    var body: some View {
        if let daemon = store.daemon {
            let appearance = Binding(
                get: {
                    shown ?? ThemeTokenSections.initial(daemon.theme.resolved, systemAppearance: system.appearance)
                },
                set: { shown = $0 })
            let choices = ThemeTokenSections(daemon.theme, appearance: appearance.wrappedValue).appearances
            PitonPage(
                settingsTitle(.theme, store), lead: SettingsSection.theme.lead,
                anchors: Self.anchors(daemon), selection: $subsection, chips: chips
            ) {
                if let error = daemon.settingsError {
                    PitonBanner(error, role: .danger, systemImage: "exclamationmark.triangle")
                }
                ColorSettings(store: store, daemon: daemon)
                FontSettings(store: store, daemon: daemon)
                #if os(iOS)
                    FontFilesSection()
                #endif
                ShapeSettings(store: store, daemon: daemon)
                TokenSections(store: store, daemon: daemon, appearance: appearance)
            }
            .pinned(PaletteSwitch(choices: choices, appearance: appearance))
            .settingsProblems(store)
        } else {
            NotConnectedPage(section: .theme, store: store)
        }
    }

    /// The subsections the page shows, in the daemon's order, with Font Files after Fonts on iPhone and iPad.
    static func anchors(_ daemon: DaemonState?) -> [PageAnchor] {
        let placed = SettingsPlaces(daemon?.settings ?? [], section: .theme).subsections.map(\.title)
        var titles: [String] = []
        for title in placed {
            titles.append(title)
            #if os(iOS)
                if title == FontSettings.subsection { titles.append(FontFilesSection.title) }
            #endif
        }
        titles += TokenSections.anchors(daemon)
        return titles.map { PageAnchor(id: $0, title: $0) }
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

/// Colors: the theme, light or dark, and the theme's palette for each appearance. Changing the theme drops the palette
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
                PitonSettingRow(themeSetting, store: store, trailing: .control(themeSelect(values)))
                if let mode = values.setting(Self.modeKey) {
                    PitonSettingRow(mode, store: store, trailing: .control(modeSelect(values)))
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

    private func themeSelect(_ values: ClientValues) -> some View {
        PitonSelect(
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

    private func modeSelect(_ values: ClientValues) -> some View {
        PitonSelect(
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
            PitonSettingRow(
                setting, store: store,
                trailing: .control(
                    PitonSelect(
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
                PitonSettingRow(style, store: store, trailing: .control(styleSelect(values)))
            } advanced: {
                ForEach(CornerSize.allCases, id: \.self) { size in
                    if let setting = values.setting(Self.sizeKey(size, theme.cornerStyle)) {
                        PitonSettingRow(
                            setting, store: store, description: Self.detail(size),
                            trailing: .control(sizeControl(size, values)))
                    }
                }
            }
        }
    }

    private func styleSelect(_ values: ClientValues) -> some View {
        PitonSelect(
            selection: Binding(
                get: { values.string(Self.styleKey) },
                set: { values.write(Self.styleKey, $0.map(JSON.string) ?? .null) }),
            options: [(String?.none, "Theme's Default"), ("chamfer", "Chamfered"), ("round", "Rounded")])
    }

    /// The size's stepper, with a reset while it's set: the theme's size again.
    private func sizeControl(_ size: CornerSize, _ values: ClientValues) -> some View {
        let key = Self.sizeKey(size, theme.cornerStyle)
        return HStack(spacing: theme.space.s) {
            if values.integer(key) != nil {
                PitonRowAction(title: "Reset to Theme's Size", systemImage: PitonRowAction.resetSymbol) {
                    values.write(key, .null)
                }
            }
            PitonStepper(
                values.setting(key)?.title ?? "Size",
                value: Binding(
                    get: { values.integer(key) ?? Int(theme.corner(size, of: theme.cornerStyle).rounded()) },
                    set: { values.write(key, .integer(Int64($0))) }),
                in: 0...24, unit: "pt")
        }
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
