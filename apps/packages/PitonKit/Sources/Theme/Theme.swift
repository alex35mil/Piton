import Foundation

/// Light or dark: what a palette is designed for.
public enum Appearance: String, Codable, Sendable, Hashable {
    case light
    case dark
}

/// Follow the system's appearance, or always one.
public enum AppearanceMode: String, Codable, Sendable, Hashable, CaseIterable {
    case system
    case light
    case dark
}

/// A color with components in 0...1 (sRGB), from `#RRGGBB` or `#RRGGBBAA`.
public struct ThemeColor: Sendable, Hashable {
    public let red: Double
    public let green: Double
    public let blue: Double
    public let alpha: Double

    public init?(hex: String) {
        guard hex.wholeMatch(of: /#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})/) != nil,
            let value = UInt64(hex.dropFirst(), radix: 16)
        else { return nil }
        let hasAlpha = hex.count == 9
        let rgb = hasAlpha ? value >> 8 : value
        red = Double((rgb >> 16) & 0xFF) / 255
        green = Double((rgb >> 8) & 0xFF) / 255
        blue = Double(rgb & 0xFF) / 255
        alpha = hasAlpha ? Double(value & 0xFF) / 255 : 1
    }
}

/// A resolved token value: a number (a length in points, or a plain number), font families in order of preference, or
/// a font weight.
public enum TokenValue: Sendable, Hashable, Codable {
    case number(Double)
    case families([String])
    /// A named value: a font weight (`semibold`) or a keyword (`shape.corner`'s `round`). The wire doesn't tell them
    /// apart; the token's key does, and its reader decides.
    case name(String)

    public init(from decoder: any Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let number = try? container.decode(Double.self) {
            self = .number(number)
        } else if let families = try? container.decode([String].self) {
            self = .families(families)
        } else {
            self = .name(try container.decode(String.self))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .number(let number): try container.encode(number)
        case .families(let families): try container.encode(families)
        case .name(let name): try container.encode(name)
        }
    }
}

/// One palette, resolved: its colors by token key.
public struct ResolvedPalette: Codable, Sendable, Hashable {
    public let id: String
    public let name: String
    /// What it was designed for: how the system's own controls draw over it.
    public let appearance: Appearance
    public let colors: [String: String]

    public init(id: String, name: String, appearance: Appearance, colors: [String: String]) {
        self.id = id
        self.name = name
        self.appearance = appearance
        self.colors = colors
    }
}

/// The theme this device draws with, resolved by the host: every token but the colors, and the palette for each
/// system appearance (with a fixed mode, both are that mode's).
public struct ResolvedTheme: Codable, Sendable, Hashable {
    public let theme: String
    public let name: String
    public let mode: AppearanceMode
    public let tokens: [String: TokenValue]
    public let light: ResolvedPalette
    public let dark: ResolvedPalette

    public init(
        theme: String, name: String, mode: AppearanceMode, tokens: [String: TokenValue], light: ResolvedPalette,
        dark: ResolvedPalette
    ) {
        self.theme = theme
        self.name = name
        self.mode = mode
        self.tokens = tokens
        self.light = light
        self.dark = dark
    }

    public func palette(for appearance: Appearance) -> ResolvedPalette {
        switch appearance {
        case .light: light
        case .dark: dark
        }
    }
}

extension ResolvedTheme {
    /// What the apps draw with before the host has ever sent a theme: the built-in theme as the daemon resolves it with
    /// no choices. Bundled as `built-in-theme.json`, which the daemon's tests write (`fixtures`), so it can't drift from
    /// the daemon's.
    public static let builtIn: ResolvedTheme = {
        guard let url = Bundle.module.url(forResource: "built-in-theme", withExtension: "json"),
            let data = try? Data(contentsOf: url),
            let theme = try? JSONDecoder().decode(ResolvedTheme.self, from: data)
        else { preconditionFailure("PitonKit's bundled built-in-theme.json is missing or doesn't decode") }
        return theme
    }()
}

/// A theme as the selects list it.
public struct ThemeSummary: Codable, Sendable, Hashable, Identifiable {
    public struct Palette: Codable, Sendable, Hashable, Identifiable {
        public let id: String
        public let name: String
        public let appearance: Appearance
    }

    public let id: String
    public let name: String
    /// Its palettes and the ones it inherits.
    public let palettes: [Palette]
}

/// The theme state the host sends: the resolved theme, or why the selection can't be used, every theme, the tokens the
/// user can set, and their overrides in effect on this device.
public struct ThemeState: Codable, Sendable, Hashable {
    public let resolved: ResolvedTheme?
    public let error: String?
    /// Pairs the resolved palettes don't keep readable: a warning to show, not a refusal.
    public let contrast: [String]
    public let themes: [ThemeSummary]
    /// Every token the user can set, in the catalog's order (the ones Fonts and Shape show left out).
    public let tokens: [ThemeToken]
    /// The overrides in effect here: every theme's, the theme in use's own, and its palettes in use's colors.
    public let customizations: [Customization]
}

/// What kind of value a theme token holds: it decides a customization's control.
public enum TokenType: Codable, Sendable, Hashable {
    /// `"#RRGGBB"` or `"#RRGGBBAA"`; only palettes set colors.
    case color
    /// Points, changed by its amount.
    case length(SettingAmount)
    case number(SettingAmount)
    /// Families in order of preference.
    case fontFamily
    /// One of `names`.
    case fontWeight(names: [String])
    /// One of `names`: a style choice.
    case keyword(names: [String])

    enum CodingKeys: String, CodingKey { case kind, names }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "color": self = .color
        case "length": self = .length(try SettingAmount(from: decoder))
        case "number": self = .number(try SettingAmount(from: decoder))
        case "font_family": self = .fontFamily
        case "font_weight": self = .fontWeight(names: try c.decode([String].self, forKey: .names))
        case "keyword": self = .keyword(names: try c.decode([String].self, forKey: .names))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown token type \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .color: try c.encode("color", forKey: .kind)
        case .length(let amount):
            try c.encode("length", forKey: .kind)
            try amount.encode(to: encoder)
        case .number(let amount):
            try c.encode("number", forKey: .kind)
            try amount.encode(to: encoder)
        case .fontFamily: try c.encode("font_family", forKey: .kind)
        case .fontWeight(let names):
            try c.encode("font_weight", forKey: .kind)
            try c.encode(names, forKey: .names)
        case .keyword(let names):
            try c.encode("keyword", forKey: .kind)
            try c.encode(names, forKey: .names)
        }
    }

    /// Typed text as a token value for `settings.set`: a number, a color, a family, or a name; an expression (`{…}`, a
    /// color's `lighten(…)` or `@`, a length's `min(…)`) as text, which the host checks. nil when it can't be one.
    public func parse(_ text: String) -> JSON? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        switch self {
        case .color:
            return .string(trimmed)
        case .length, .number:
            if let whole = Int64(trimmed) { return .integer(whole) }
            if let number = Double(trimmed), number.isFinite { return .number(number) }
            return trimmed.hasPrefix("{") || trimmed.hasPrefix("min(") || trimmed.hasPrefix("max(")
                ? .string(trimmed) : nil
        case .fontFamily:
            return .string(trimmed)
        case .fontWeight(let names), .keyword(let names):
            return names.contains(trimmed) || trimmed.hasPrefix("{") ? .string(trimmed) : nil
        }
    }

    /// Set in a palette (colors), else for a theme or every theme.
    public var inPalette: Bool {
        switch self {
        case .color: true
        case .length, .number, .fontFamily, .fontWeight, .keyword: false
        }
    }
}

/// A theme token as Settings lists it: its name, its section (`group`), whether it waits under Advanced, and what it
/// does.
public struct ThemeToken: Codable, Sendable, Hashable, Identifiable {
    public let key: String
    public let title: String
    public let group: String
    public let groupTitle: String
    /// Whether its section holds colors: shown from the palette picked, after the other sections.
    public let groupColors: Bool
    public let summary: String
    public let advanced: Bool
    public let tokenType: TokenType

    public var id: String { key }

    enum CodingKeys: String, CodingKey {
        case key, title, group, summary, advanced
        case groupTitle = "group_title"
        case groupColors = "group_colors"
        case tokenType = "token_type"
    }
}

/// Where a customization (a token override) applies: every theme, one theme, or one of a theme's palettes.
public enum CustomizationTarget: Codable, Sendable, Hashable {
    case everyTheme
    case theme(String)
    case palette(theme: String, palette: String)

    enum CodingKeys: String, CodingKey { case kind, theme, palette }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "every_theme": self = .everyTheme
        case "theme": self = .theme(try c.decode(String.self, forKey: .theme))
        case "palette":
            self = .palette(
                theme: try c.decode(String.self, forKey: .theme), palette: try c.decode(String.self, forKey: .palette))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown customization target \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .everyTheme: try c.encode("every_theme", forKey: .kind)
        case .theme(let theme):
            try c.encode("theme", forKey: .kind)
            try c.encode(theme, forKey: .theme)
        case .palette(let theme, let palette):
            try c.encode("palette", forKey: .kind)
            try c.encode(theme, forKey: .theme)
            try c.encode(palette, forKey: .palette)
        }
    }

    /// The key of `token`'s override here, as the client file writes it.
    public func key(_ token: String) -> String {
        switch self {
        case .everyTheme: "appearance.tokens.\"\(token)\""
        case .theme(let theme): "appearance.overrides.\(theme).tokens.\"\(token)\""
        case .palette(let theme, let palette): "appearance.overrides.\(theme).palettes.\(palette).\"\(token)\""
        }
    }

    /// Whether a token of `type` can be set here: colors in a palette only, everything else elsewhere.
    public func takes(_ type: TokenType) -> Bool {
        switch self {
        case .everyTheme, .theme: !type.inPalette
        case .palette: type.inPalette
        }
    }
}

/// One override in effect: where it applies, its token, and its setting (value, device sections, title and summary).
public struct Customization: Codable, Sendable, Hashable, Identifiable {
    public let target: CustomizationTarget
    public let token: String
    public let setting: Setting

    public var id: String { setting.key }
}

/// This device's copy of the last theme the host resolved for it, for starting offline. A selection the host can't
/// resolve keeps the last good one.
public struct ThemeCache {
    let defaults: UserDefaults
    static let key = "appearance.theme"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    public func cache(_ state: DaemonState) {
        guard let resolved = state.theme.resolved, let data = try? JSONEncoder().encode(resolved) else { return }
        defaults.set(data, forKey: Self.key)
    }

    public func theme() -> ResolvedTheme? {
        guard let data = defaults.data(forKey: Self.key) else { return nil }
        return try? JSONDecoder().decode(ResolvedTheme.self, from: data)
    }
}
