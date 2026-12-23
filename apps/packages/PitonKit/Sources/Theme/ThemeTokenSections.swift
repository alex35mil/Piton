import Foundation

/// Settings › Appearance's token sections: every token the user can set, as the theme in use draws it, in sections by area
/// (the catalog's groups, in the daemon's order), each with its common tokens shown and the rest under Advanced. The
/// sizes and names come first (`sections`), then the colors (`colorSections`), which follow the palette picked. A row's value
/// is the user's override where there is one, else the resolved theme's. A non-color token's override is for every
/// theme; a color's is for the palette `appearance` picks (the light or the dark one the theme draws with). The theme in
/// use may also have its own value for a non-color token in the file: that one wins, and the row says so.
public struct ThemeTokenSections: Sendable, Equatable {
    public struct Section: Sendable, Equatable, Identifiable {
        public let title: String
        public let basic: [Row]
        public let advanced: [Row]

        public var id: String { title }
    }

    public struct Row: Sendable, Equatable, Identifiable {
        public let token: ThemeToken
        /// The key a change writes: every theme's, or the shown palette's for a color.
        public let key: String
        /// The user's override at `key`, as this device sees it (its value and device sections); nil when there's none.
        public let override: Setting?
        /// The value the theme in use resolves to here, as a file would write it: `#RRGGBB` for a color, a number, or a
        /// name; nil when the host didn't send one.
        public let resolved: JSON?
        /// The theme in use's own override, which wins over `key`'s: shown so a change at `key` that does nothing isn't
        /// a surprise.
        public let themeOverride: Setting?

        public var id: String { token.key }

        /// What the row shows: the override's value, else the theme's.
        public var value: JSON? {
            guard let override, override.value != .null else { return resolved }
            return override.value
        }

        /// Whether this device's value is the user's (Reset puts the theme's back).
        public var isChanged: Bool {
            guard let override else { return false }
            switch override.location {
            case .devices(_, let section): return section != nil
            case .file, .entries: return false
            }
        }
    }

    /// A palette the page's switch offers: its appearance and its name.
    public struct Choice: Sendable, Equatable {
        public let appearance: Appearance
        public let name: String
    }

    /// The palettes the theme in use draws with, when light and dark differ: what the page's switch offers, dark first.
    /// Empty when one palette serves both (a fixed mode, or a theme with palettes of one appearance).
    public let appearances: [Choice]
    /// The sections of sizes, numbers, and names.
    public let sections: [Section]
    /// The sections of colors, from the palette `appearance` picked.
    public let colorSections: [Section]

    /// The sections `state` shows, with colors from the palette for `appearance`. Without a resolved theme (the host
    /// couldn't resolve the selection), there's nothing to show.
    public init(_ state: ThemeState, appearance: Appearance) {
        guard let theme = state.resolved else {
            appearances = []
            sections = []
            colorSections = []
            return
        }
        appearances =
            theme.light.id == theme.dark.id
            ? []
            : [Choice(appearance: .dark, name: theme.dark.name), Choice(appearance: .light, name: theme.light.name)]
        let palette = theme.palette(for: appearance)
        let overrides = Dictionary(
            state.customizations.map { ($0.setting.key, $0.setting) }, uniquingKeysWith: { first, _ in first })
        var order: [(group: String, colors: Bool)] = []
        var rows: [String: (title: String, basic: [Row], advanced: [Row])] = [:]
        for token in state.tokens {
            let target: CustomizationTarget =
                token.tokenType.inPalette ? .palette(theme: theme.theme, palette: palette.id) : .everyTheme
            let key = target.key(token.key)
            let resolved: JSON? =
                token.tokenType.inPalette
                ? palette.colors[token.key].map(JSON.string)
                : theme.tokens[token.key].map(Self.json)
            let themeOverride =
                token.tokenType.inPalette ? nil : overrides[CustomizationTarget.theme(theme.theme).key(token.key)]
            let row = Row(
                token: token, key: key, override: overrides[key], resolved: resolved, themeOverride: themeOverride)
            if rows[token.group] == nil {
                order.append((token.group, token.groupColors))
                rows[token.group] = (token.groupTitle, [], [])
            }
            if token.advanced {
                rows[token.group]?.advanced.append(row)
            } else {
                rows[token.group]?.basic.append(row)
            }
        }
        let section = { (group: String) in
            rows[group].map { Section(title: $0.title, basic: $0.basic, advanced: $0.advanced) }
        }
        sections = order.filter { !$0.colors }.compactMap { section($0.group) }
        colorSections = order.filter(\.colors).compactMap { section($0.group) }
    }

    /// The appearance the page opens on: the one the device draws now.
    public static func initial(_ theme: ResolvedTheme?, systemAppearance: Appearance) -> Appearance {
        guard let theme else { return systemAppearance }
        switch theme.mode {
        case .system: return systemAppearance
        case .light: return .light
        case .dark: return .dark
        }
    }

    private static func json(_ value: TokenValue) -> JSON {
        switch value {
        case .number(let n) where n.rounded() == n && abs(n) < 1e15: .integer(Int64(n))
        case .number(let n): .number(n)
        case .families(let families): .array(families.map(JSON.string))
        case .name(let name): .string(name)
        }
    }
}
