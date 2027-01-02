import Foundation

#if canImport(UIKit)
    import UIKit
#endif

// Daemon-wide state and the settings the apps show and change.
// Mirrored from the daemon: see `Protocol.swift`.

/// Daemon-wide state.
public struct DaemonState: Codable, Sendable, Hashable {
    /// `<package version> (<git commit>[-dirty])` of the running daemon.
    public let version: String
    /// This host's identity: stable across restarts and kept when the host's state moves to a replacement Mac.
    public let hostID: String
    /// Keep-awake is enabled: the Mac is held awake while sessions are live (idle ones too), so the phone can reach
    /// them. `daemon.keep_awake` in the host's `config.host.toml`, toggled from the apps.
    public let keepAwake: Bool
    /// Push is turned on (`notifications.push.enabled` in the host's `config.host.toml`): this device registers for it only
    /// then.
    public let pushNotifications: Bool
    /// The number on the app's icon: the unread sessions; on a phone, none while push is off.
    public let badge: Int
    /// The Mac is being held awake right now (enabled and at least one live session).
    public let awake: Bool
    public let sessions: Int
    /// Host logging: this Mac's app, the daemon, and the phone-log collector.
    public let logging: HostLogging
    /// Every setting the apps show: its value, where it lives, whether it waits for a restart, and where Settings shows
    /// it.
    public let settings: [Setting]
    /// Settings' sections, in order, each with its group.
    public let settingsSections: [SettingsSectionInfo]
    /// The client file's `[[keyboard.shortcuts]]` blocks as written, every device's (the last good read's when the
    /// file can't be used).
    public let keyboardShortcuts: [KeymapBlockWire]
    /// The kinds of flags a session can have, in the order the user is offered them.
    public let sessionFlags: [SessionFlagKind]
    /// The word each session status shows.
    public let statusLabels: StatusLabels
    /// The theme this device draws with, and every theme for the selects.
    public let theme: ThemeState
    /// Why the host's configuration files can't be used right now (the settings are the last good values).
    public let settingsError: String?
    /// Why there's no whole backup of the host's data today, or what the last one lacks.
    public let backupProblem: String?
    /// The credential refresh: none, waiting for its sessions, restarting them, or how the last one ended.
    public let credentialRefresh: CredentialRefresh

    enum CodingKeys: String, CodingKey {
        case version, awake, sessions, logging, settings, theme, badge
        case pushNotifications = "push_notifications"
        case hostID = "host_id"
        case keepAwake = "keep_awake"
        case keyboardShortcuts = "keyboard_shortcuts"
        case sessionFlags = "session_flags"
        case statusLabels = "status_labels"
        case settingsSections = "settings_sections"
        case settingsError = "settings_error"
        case backupProblem = "backup_problem"
        case credentialRefresh = "credential_refresh"
    }

    /// The setting `key` names in `scope`: a catalog setting, or a theme customization (a client setting the theme state
    /// lists with where it applies).
    public func setting(_ scope: SettingScope, _ key: String) -> Setting? {
        settings.first { $0.scope == scope && $0.key == key }
            ?? theme.customizations.first { $0.setting.scope == scope && $0.setting.key == key }?.setting
    }
}

/// Which of the host's global files a setting lives in.
public enum SettingScope: String, Codable, Sendable, Hashable {
    /// `config.host.toml` / `config.host.local.toml`: how the daemon runs and this host's preferences.
    case host
    /// `config.client.toml`: the apps' preferences, each for every device or per device section. It has no local file.
    case client
    /// The global `config.toml` / `config.local.toml`: the defaults every project inherits.
    case project

    /// The file of `placement`, as the user sees it.
    public func fileName(_ placement: SettingPlacement) -> String {
        switch (self, placement) {
        case (.host, .shared): "config.host.toml"
        case (.host, .local): "config.host.local.toml"
        case (.client, .shared), (.client, .local): "config.client.toml"
        case (.project, .shared): "config.toml"
        case (.project, .local): "config.local.toml"
        }
    }
}

/// The device a client runs on, as its hello tells the host: it decides which of the client file's device sections
/// apply.
public enum ClientDevice: String, Codable, Sendable, Hashable, CaseIterable {
    case mac
    case iphone
    case ipad

    /// The device this app runs on: the Mac app is `mac`; the iOS app tells an iPad from an iPhone by its idiom.
    @MainActor public static var current: ClientDevice {
        #if os(macOS)
            .mac
        #else
            switch UIDevice.current.userInterfaceIdiom {
            case .pad: .ipad
            // The iOS app runs on iPhone and iPad only; any other idiom it might report is a phone-sized one.
            case .phone, .mac, .tv, .carPlay, .vision, .unspecified: .iphone
            @unknown default: .iphone
            }
        #endif
    }

    /// The sections that apply to this device, broadest first.
    public var sections: [DeviceSection] {
        switch self {
        case .mac: [.default, .mac]
        case .iphone: [.default, .mobile, .iphone]
        case .ipad: [.default, .mobile, .ipad]
        }
    }
}

/// One section of a client setting's value: every device, or the devices it names. Named by device, never by OS.
public enum DeviceSection: String, Codable, Sendable, Hashable, CaseIterable {
    /// Every device.
    case `default`
    case mac
    /// iPhone and iPad.
    case mobile
    case iphone
    case ipad
}

/// Where a setting's value is set.
public enum SettingLocation: Codable, Sendable, Hashable {
    /// A host or project setting: the file of its pair that sets it; nil when neither does (the default applies).
    case file(placement: SettingPlacement?)
    /// A client setting: every section the client file sets, and the one in effect on this device (nil: none applies,
    /// the default does).
    case devices(sections: [DeviceSection: JSON], section: DeviceSection?)
    /// A value the shared and local files merge entry by entry (a map, the presets, `workers.clone.skipped_paths`): each entry of each
    /// file, the local one before the shared one for the same entry.
    case entries([SettingEntry])

    enum CodingKeys: String, CodingKey { case kind, placement, sections, section, entries }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "file": self = .file(placement: try c.decodeIfPresent(SettingPlacement.self, forKey: .placement))
        case "devices":
            let raw = try c.decode([String: JSON].self, forKey: .sections)
            var sections: [DeviceSection: JSON] = [:]
            for (name, value) in raw {
                guard let section = DeviceSection(rawValue: name) else {
                    throw DecodingError.dataCorruptedError(
                        forKey: .sections, in: c, debugDescription: "unknown device section \(name)")
                }
                sections[section] = value
            }
            self = .devices(sections: sections, section: try c.decodeIfPresent(DeviceSection.self, forKey: .section))
        case "entries": self = .entries(try c.decode([SettingEntry].self, forKey: .entries))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown setting location \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .file(let placement):
            try c.encode("file", forKey: .kind)
            try c.encode(placement, forKey: .placement)
        case .devices(let sections, let section):
            try c.encode("devices", forKey: .kind)
            try c.encode(
                Dictionary(uniqueKeysWithValues: sections.map { ($0.key.rawValue, $0.value) }), forKey: .sections)
            try c.encode(section, forKey: .section)
        case .entries(let entries):
            try c.encode("entries", forKey: .kind)
            try c.encode(entries, forKey: .entries)
        }
    }
}

/// What happens to one entry of a per-entry setting, in its file.
public enum SettingEntryChange: Sendable, Hashable {
    /// Set a map key's value, or the list item (its name, or a table with its name and options); a new entry is added.
    case set(JSON)
    /// A new entry whose key the host makes from the name sent as the entry: a kind of flag's.
    case add(JSON)
    /// Rename a map key or a text list's item, keeping its value and place.
    case rename(String)
    case remove
    /// Move it to the other file of the pair.
    case move
}

/// One entry of a per-entry setting, in one file.
public struct SettingEntry: Codable, Sendable, Hashable {
    /// The map key, or the list item's name.
    public let entry: String
    /// As the file writes it: a map's value, or the list item (its name, or a table with its name and options).
    public let value: JSON
    public let placement: SettingPlacement
    public let overridden: SettingOverridden
    /// A list item's options, each with the value in effect and where it comes from.
    public let options: [SettingEffectiveOption]

    enum CodingKeys: String, CodingKey { case entry, value, placement, overridden, options }

    public init(
        entry: String, value: JSON, placement: SettingPlacement, overridden: SettingOverridden = .no,
        options: [SettingEffectiveOption] = []
    ) {
        self.entry = entry
        self.value = value
        self.placement = placement
        self.overridden = overridden
        self.options = options
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        entry = try c.decode(String.self, forKey: .entry)
        value = try c.decode(JSON.self, forKey: .value)
        placement = try c.decode(SettingPlacement.self, forKey: .placement)
        overridden = try c.decode(SettingOverridden.self, forKey: .overridden)
        options = try c.decodeIfPresent([SettingEffectiveOption].self, forKey: .options) ?? []
    }
}

/// Whether the local file's entry overrides a shared one.
public enum SettingOverridden: Codable, Sendable, Hashable {
    case no
    /// The local file sets the same entry: this one isn't in effect.
    case whole
    /// The local entry of the same item sets these options.
    case options([String])

    enum CodingKeys: String, CodingKey { case kind, keys }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "no": self = .no
        case "whole": self = .whole
        case "options": self = .options(try c.decode([String].self, forKey: .keys))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown override \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .no: try c.encode("no", forKey: .kind)
        case .whole: try c.encode("whole", forKey: .kind)
        case .options(let keys):
            try c.encode("options", forKey: .kind)
            try c.encode(keys, forKey: .keys)
        }
    }
}

/// One option of a list item, as sessions get it.
public struct SettingEffectiveOption: Codable, Sendable, Hashable {
    public let key: String
    /// What this entry sets, if it does.
    public let set: String?
    /// The value in effect.
    public let value: String
    public let source: Source

    /// Where the value in effect comes from.
    public enum Source: String, Codable, Sendable, Hashable {
        case shared, local
        case `default`
    }

    public init(key: String, set: String?, value: String, source: Source) {
        self.key = key
        self.set = set
        self.value = value
        self.source = source
    }
}

/// One value a setting takes, as written, and what it does.
public struct SettingChoice: Codable, Sendable, Hashable {
    public let name: String
    /// Its name in Settings: the daemon's, else `name` capitalized.
    public let title: String
    public let description: String?

    enum CodingKeys: String, CodingKey { case name, title, description }

    public init(_ name: String, title: String? = nil, description: String? = nil) {
        self.name = name
        self.title = title ?? name.capitalized
        self.description = description
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            try c.decode(String.self, forKey: .name), title: try c.decodeIfPresent(String.self, forKey: .title),
            description: try c.decodeIfPresent(String.self, forKey: .description))
    }
}

extension [SettingChoice] {
    /// What Settings calls the value written as `name`: its choice's title, or `name` capitalized when it's none of
    /// them.
    public func title(_ name: String) -> String {
        first { $0.name == name }?.title ?? name.capitalized
    }
}

/// One item a list of choices may hold (a preset), with the options an entry of it may set.
public struct SettingListChoice: Codable, Sendable, Hashable {
    public let name: String
    public let description: String?
    public let options: [SettingChoiceOption]

    enum CodingKeys: String, CodingKey { case name, description, options }

    public init(_ name: String, description: String? = nil, options: [SettingChoiceOption] = []) {
        self.name = name
        self.description = description
        self.options = options
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        description = try c.decodeIfPresent(String.self, forKey: .description)
        options = try c.decodeIfPresent([SettingChoiceOption].self, forKey: .options) ?? []
    }
}

/// An option an item of a list may set in its table (`{ name = "pi-claude-code", login = "keychain" }`).
public struct SettingChoiceOption: Codable, Sendable, Hashable {
    public let key: String
    public let title: String
    public let values: [SettingChoice]
    /// The value when no file sets it.
    public let `default`: String

    public init(key: String, title: String, values: [SettingChoice], default: String) {
        self.key = key
        self.title = title
        self.values = values
        self.default = `default`
    }
}

/// A widget of the session's view as Settings offers it: what it shows, and whether it may start extended.
public struct SettingWidgetChoice: Codable, Sendable, Hashable {
    public let name: String
    public let description: String?
    public let extends: Bool

    public init(name: String, description: String? = nil, extends: Bool) {
        self.name = name
        self.description = description
        self.extends = extends
    }
}

/// A section of Settings. The daemon places every setting in one and lists them in order; the apps draw each and add
/// the device's own rows (the connection, the version) to the sections that have them.
public enum SettingsSection: String, Codable, Sendable, Hashable, CaseIterable, Identifiable {
    case general
    case connection
    case appearance
    case workspace
    case keyboard
    case projects
    case sessions
    case chats
    case workers
    case workflows
    case sandbox
    case pi
    case integrations
    case logging

    public var id: Self { self }
}

/// The groups Settings lists its sections under.
public enum SettingsGroup: String, Codable, Sendable, Hashable {
    case app
    case agents
    case system
}

/// A section as Settings lists it.
public struct SettingsSectionInfo: Codable, Sendable, Hashable, Identifiable {
    public let section: SettingsSection
    public let group: SettingsGroup
    public let groupTitle: String
    public let title: String
    /// The subsections its settings are placed in, in order.
    public let subsections: [SettingsSubsection]

    public var id: SettingsSection { section }

    enum CodingKeys: String, CodingKey {
        case section, group, title, subsections
        case groupTitle = "group_title"
    }

    /// The caption of the subsection titled `title`: where its settings live in the files.
    public func caption(_ title: String) -> String? {
        subsections.first { $0.title == title }?.caption
    }

    /// The sections `device` lists before any host has sent its own (a phone without an address): bundled with
    /// PitonKit as `settings-sections.json`, each device's list, which the daemon's tests write (`fixtures`), so it
    /// can't drift from the daemon's.
    public static func bundled(for device: ClientDevice) -> [SettingsSectionInfo] {
        bundledByDevice[device] ?? []
    }

    private static let bundledByDevice: [ClientDevice: [SettingsSectionInfo]] = {
        guard let url = Bundle.module.url(forResource: "settings-sections", withExtension: "json"),
            let data = try? Data(contentsOf: url),
            let byName = try? JSONDecoder().decode([String: [SettingsSectionInfo]].self, from: data)
        else { preconditionFailure("PitonKit's bundled settings-sections.json is missing or doesn't decode") }
        return Dictionary(
            uniqueKeysWithValues: ClientDevice.allCases.map { device in
                guard let sections = byName[device.rawValue] else {
                    preconditionFailure("PitonKit's bundled settings-sections.json has no \(device.rawValue) list")
                }
                return (device, sections)
            })
    }()
}

/// A subsection: its title, and where its settings live in the files (`config.host.toml › [integrations.tailscale]`),
/// shown faintly beside the title.
public struct SettingsSubsection: Codable, Sendable, Hashable {
    public let title: String
    public let caption: String
}

/// Where Settings shows a setting: its section, the subsection in it, and whether it waits under the subsection's
/// Advanced fold.
public struct SettingPlace: Codable, Sendable, Hashable {
    public let section: SettingsSection
    public let subsection: String
    public let advanced: Bool
    /// The session widget it belongs to (its name), when it's one widget's: a phone shows it on that widget's page.
    public var widget: String?
}

/// A settings change the host refused: the key and the host's reason.
public struct SettingsProblem: Sendable, Hashable {
    public let key: String
    public let message: String
}

/// Where a settings change goes: a file of a host or project setting's pair, or a client setting's device section.
public enum SettingTarget: Sendable, Hashable {
    /// `local`: move it to the `.local` file (`true`) or the shared one (`false`); nil keeps it where it is.
    case file(local: Bool?)
    /// Set (or, with `null`, remove) this section; the host also removes this device's narrower sections, so the chosen
    /// one is in effect here.
    case section(DeviceSection)
}

/// One setting of the host: a key of one of its global files.
public struct Setting: Codable, Sendable, Hashable, Identifiable {
    /// The key as written in its file (`pi.stop.kill_after` is `[pi.stop] kill_after`).
    public let key: String
    public let scope: SettingScope
    /// The value in effect: the file's (for a client setting, on this device), else the default.
    public let value: JSON
    /// Where the value is set.
    public let location: SettingLocation
    public let valueType: SettingValueType
    public let applies: SettingApplies
    /// Where Settings shows it.
    public let place: SettingPlace
    /// Its name in Settings, in words.
    public let title: String
    /// One line under the title, when the title alone doesn't say what it does.
    public let description: String?
    /// Something the user should fix, shown with the setting: an integration enabled but not installed.
    public let warning: String?
    /// For a list the host shows by name (folders), where each shown item is in `value`, which keeps the file's order
    /// (`SettingList`). Nil for every other setting.
    public var sorted: [Int]?

    public var id: String { "\(scope.rawValue).\(key)" }

    enum CodingKeys: String, CodingKey {
        case key, scope, value, location, applies, place, title, description, warning, sorted
        case valueType = "value_type"
    }

    /// Where a changed value goes: the file that sets it now (the shared one when none does), or the device section in
    /// effect here (every device when none is).
    public var changeTarget: SettingTarget {
        switch location {
        case .file, .entries: .file(local: nil)
        case .devices(_, let section): .section(section ?? .default)
        }
    }

    /// The file of its pair a host or project setting is in; nil for a client setting, a per-entry setting (each entry
    /// has its own), or when no file sets it.
    public var placement: SettingPlacement? {
        switch location {
        case .file(let placement): placement
        case .devices, .entries: nil
        }
    }
}

/// Which file of a scope's pair sets a key: the shared one (every host through dotfiles) or the `.local` one (this
/// host).
public enum SettingPlacement: String, Codable, Sendable {
    case shared
    case local
}

public enum SettingValueType: Codable, Sendable, Hashable {
    case bool
    case text
    /// A command as one line, typed as in a terminal: the host splits it into the file's list of arguments.
    case commandLine
    /// A list of text. Whether the files merge it whole or per entry is the setting's location's to say.
    case textList
    /// A whole number from `min` to `max`, changed `step` at a time; `unit` after it (`pt`, `%`).
    case integer(min: Int, max: Int, step: Int, unit: String?)
    /// A whole number, as `integer`'s, or `word` (`"window"`: the model's). `start` is the number a change from the word
    /// starts with; `numberTitle` what the control calls a number.
    case integerOrWord(amount: SettingAmount, start: Int, numberTitle: String, word: SettingChoice)
    /// A length of time as text (`"10s"`); `"never"` too when `never`.
    case duration(never: Bool)
    case choice(options: [SettingChoice])
    /// Several of the listed choices, each once, each its name or a table with its name and options. Per entry.
    case choiceList(choices: [SettingListChoice])
    /// A table of keys (paths, hosts, names) to one of the listed values: one row per entry. Per entry. `placeholder`
    /// names the forms a key takes.
    case map(values: [SettingChoice], placeholder: String)
    /// A list of pairs of text, which the files replace whole. The placeholders are an example of each half.
    case textPairs(first: String, second: String)
    /// The models new sessions start with (`SettingModels`): a profile by its name, or a model choice.
    case models
    /// The model profiles: a table of names to model choices (`ModelChoice`). Per entry.
    case modelProfiles
    /// The kinds of flags: a table of keys to a name, a short one, one of `colors`, and one of `priorities`, or
    /// `false`, over the `defaults`.
    /// Per entry (`FlagEntries`).
    case flags(colors: [SettingChoice], priorities: [SettingChoice], defaults: [SessionFlagKind])
    /// The session's widgets, in order: a list of the listed ones, each once, each its name or a table with its `name`
    /// and, for one that extends, `extended`.
    case sessionWidgets([SettingWidgetChoice])
    /// A theme token's value (a customization): its type decides the control.
    case token(TokenType)

    enum CodingKeys: String, CodingKey {
        case kind, options, choices, values, placeholder, placeholders, never, widgets, colors, priorities, defaults,
            min, max,
            step, unit,
            start, word
        case tokenType = "token_type"
        case numberTitle = "number_title"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "bool": self = .bool
        case "text": self = .text
        case "command_line": self = .commandLine
        case "text_list": self = .textList
        case "integer":
            self = .integer(
                min: try c.decode(Int.self, forKey: .min), max: try c.decode(Int.self, forKey: .max),
                step: try c.decode(Int.self, forKey: .step), unit: try c.decodeIfPresent(String.self, forKey: .unit))
        case "integer_or_word":
            var amount = try SettingAmount(from: decoder)
            amount.whole = true
            self = .integerOrWord(
                amount: amount, start: try c.decode(Int.self, forKey: .start),
                numberTitle: try c.decode(String.self, forKey: .numberTitle),
                word: try c.decode(SettingChoice.self, forKey: .word))
        case "duration": self = .duration(never: try c.decode(Bool.self, forKey: .never))
        case "choice": self = .choice(options: try c.decode([SettingChoice].self, forKey: .options))
        case "choice_list": self = .choiceList(choices: try c.decode([SettingListChoice].self, forKey: .choices))
        case "map":
            self = .map(
                values: try c.decode([SettingChoice].self, forKey: .values),
                placeholder: try c.decode(String.self, forKey: .placeholder))
        case "text_pairs":
            let placeholders = try c.decode([String].self, forKey: .placeholders)
            guard placeholders.count == 2 else {
                throw DecodingError.dataCorruptedError(
                    forKey: .placeholders, in: c, debugDescription: "a pair has two placeholders")
            }
            self = .textPairs(first: placeholders[0], second: placeholders[1])
        case "models": self = .models
        case "model_profiles": self = .modelProfiles
        case "flags":
            self = .flags(
                colors: try c.decode([SettingChoice].self, forKey: .colors),
                priorities: try c.decode([SettingChoice].self, forKey: .priorities),
                defaults: try c.decode([SessionFlagKind].self, forKey: .defaults))
        case "session_widgets":
            self = .sessionWidgets(try c.decode([SettingWidgetChoice].self, forKey: .widgets))
        case "token": self = .token(try c.decode(TokenType.self, forKey: .tokenType))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown setting value type \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .bool: try c.encode("bool", forKey: .kind)
        case .text: try c.encode("text", forKey: .kind)
        case .commandLine: try c.encode("command_line", forKey: .kind)
        case .textList: try c.encode("text_list", forKey: .kind)
        case .integer(let min, let max, let step, let unit):
            try c.encode("integer", forKey: .kind)
            try c.encode(min, forKey: .min)
            try c.encode(max, forKey: .max)
            try c.encode(step, forKey: .step)
            try c.encodeIfPresent(unit, forKey: .unit)
        case .integerOrWord(let amount, let start, let numberTitle, let word):
            try amount.encode(to: encoder)
            try c.encode("integer_or_word", forKey: .kind)
            try c.encode(start, forKey: .start)
            try c.encode(numberTitle, forKey: .numberTitle)
            try c.encode(word, forKey: .word)
        case .duration(let never):
            try c.encode("duration", forKey: .kind)
            try c.encode(never, forKey: .never)
        case .choice(let options):
            try c.encode("choice", forKey: .kind)
            try c.encode(options, forKey: .options)
        case .choiceList(let choices):
            try c.encode("choice_list", forKey: .kind)
            try c.encode(choices, forKey: .choices)
        case .map(let values, let placeholder):
            try c.encode("map", forKey: .kind)
            try c.encode(values, forKey: .values)
            try c.encode(placeholder, forKey: .placeholder)
        case .textPairs(let first, let second):
            try c.encode("text_pairs", forKey: .kind)
            try c.encode([first, second], forKey: .placeholders)
        case .models: try c.encode("models", forKey: .kind)
        case .modelProfiles: try c.encode("model_profiles", forKey: .kind)
        case .flags(let colors, let priorities, let defaults):
            try c.encode("flags", forKey: .kind)
            try c.encode(colors, forKey: .colors)
            try c.encode(priorities, forKey: .priorities)
            try c.encode(defaults, forKey: .defaults)
        case .sessionWidgets(let widgets):
            try c.encode("session_widgets", forKey: .kind)
            try c.encode(widgets, forKey: .widgets)
        case .token(let type):
            try c.encode("token", forKey: .kind)
            try c.encode(type, forKey: .tokenType)
        }
    }
}

/// When a change takes effect.
public enum SettingApplies: Codable, Sendable, Hashable {
    /// At once, or for the next session.
    case live
    /// When the daemon restarts; `pending` when it changed since the daemon started.
    case restart(pending: Bool)

    enum CodingKeys: String, CodingKey { case kind, pending }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "live": self = .live
        case "restart": self = .restart(pending: try c.decode(Bool.self, forKey: .pending))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown setting applies \(other)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .live: try c.encode("live", forKey: .kind)
        case .restart(let pending):
            try c.encode("restart", forKey: .kind)
            try c.encode(pending, forKey: .pending)
        }
    }
}
