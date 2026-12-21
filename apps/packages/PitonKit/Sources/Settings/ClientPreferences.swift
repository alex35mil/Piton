import Foundation

/// A font the user picks over any theme: an override of a font token, kept by the host in its `config.client.toml`,
/// for every device or per device section. The host keeps only the family's name; each device has its own copy of the
/// font (installed on the Mac, imported on iPhone and iPad), and a device without it draws the system font.
public enum ThemeFont: CaseIterable, Sendable {
    case text
    case code

    /// The key in `config.client.toml`: an override of the font token, for every theme.
    public var key: String {
        switch self {
        case .text: "appearance.tokens.\"font.body.family\""
        case .code: "appearance.tokens.\"font.mono.family\""
        }
    }

    /// The family a font setting names: its first, as a theme lists families in order of preference; nil while unset
    /// (the theme's applies).
    public static func family(_ value: JSON) -> String? {
        switch value {
        case .string(let family): family
        case .array(let families): families.first?.string
        case .null, .bool, .integer, .number, .object: nil
        }
    }
}

/// Client preferences on this device: the host's values for this device, cached from a pushed daemon state for the
/// next offline start.
public struct ClientPreferences {
    let defaults: UserDefaults

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// Keeps the host's values for this device: the keymap in `KeymapCache`, the theme (fonts included) in
    /// `ThemeCache`, the layout in `LayoutPreferences`, the widgets in `SessionWidgetPreferences`.
    public func cache(_ state: DaemonState) {
        KeymapCache(defaults: defaults).cache(state)
        ThemeCache(defaults: defaults).cache(state)
        LayoutPreferences(defaults: defaults).cache(state)
        SessionWidgetPreferences(defaults: defaults).cache(state)
    }
}
