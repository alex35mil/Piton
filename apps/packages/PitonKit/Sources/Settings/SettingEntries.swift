import Foundation

/// A per-entry setting's rows: the model of its editor. The shared and local files merge such a value entry by entry
/// (a `[sandbox]` map, the presets, `workers.clone.skipped_paths`), so each entry of each file is its own row, changed in the file
/// that holds it and nowhere else. A key in both files is two rows, together: the local one first, in effect; the shared
/// one after it, overridden (a map key) or with the options the local one sets overridden (a preset).
public struct SettingEntries: Equatable, Sendable {
    /// What kind of rows these are.
    public enum Kind: Equatable, Sendable {
        /// A map's rows: a key, and one of `values`. `placeholder` names the forms a key takes.
        case map(values: [SettingChoice], placeholder: String)
        /// A text list's rows: each item's text.
        case text
        /// A list of `choices`' rows: each a choice, with its options.
        case choices([SettingListChoice])
        /// The model profiles' rows: a name, and its models.
        case profiles
        /// The user's kinds of flags' rows: a name, and one of `colors`. A row's entry is its key, which stays.
        case flags(colors: [SettingChoice])
    }

    /// One entry of one file.
    public struct Row: Equatable, Sendable, Identifiable {
        public let entry: String
        public let placement: SettingPlacement
        /// A map's value, or a list item as written (its name, or a table with its name and options).
        public let value: JSON
        public let overridden: SettingOverridden
        /// A list item's choice, when it's a listed one: its description and options.
        public let choice: SettingListChoice?
        /// Each option of the choice, with what this row sets and the value in effect.
        public let options: [SettingEffectiveOption]

        public var id: String { "\(placement.rawValue).\(entry)" }

        /// The map value this row sets.
        public var mapValue: String? { value.string }

        /// The models a profile's row sets.
        public var models: ModelChoice { (try? value.decode(ModelChoice.self)) ?? .defaults }

        /// The name a flag's row sets.
        public var flagName: String { value["name"]?.string ?? entry }

        /// The color a flag's row sets.
        public var flagColor: String { value["color"]?.string ?? "" }

        /// Not in effect at all: a nearer file sets the same entry.
        public var isOverridden: Bool {
            switch overridden {
            case .whole: true
            case .no, .options: false
            }
        }
    }

    public let scope: SettingScope
    public let key: String
    public let kind: Kind
    /// Every row, in order: by entry, the local row before the shared one.
    public let rows: [Row]

    /// The rows of `setting`, or nil when it isn't a per-entry setting.
    public init?(_ setting: Setting) {
        guard case .entries(let entries) = setting.location else { return nil }
        let kind: Kind
        switch setting.valueType {
        case .map(let values, let placeholder): kind = .map(values: values, placeholder: placeholder)
        case .textList: kind = .text
        case .choiceList(let choices): kind = .choices(choices)
        case .modelProfiles: kind = .profiles
        case .flags(let colors): kind = .flags(colors: colors)
        case .bool, .text, .commandLine, .integer, .integerOrWord, .duration, .choice, .models, .textPairs,
            .sessionWidgets, .token:
            return nil
        }
        scope = setting.scope
        key = setting.key
        self.kind = kind
        let choices: [SettingListChoice] =
            switch kind {
            case .choices(let choices): choices
            case .map, .text, .profiles, .flags: []
            }
        rows = entries.map { entry in
            Row(
                entry: entry.entry, placement: entry.placement, value: entry.value, overridden: entry.overridden,
                choice: choices.first { $0.name == entry.entry }, options: entry.options)
        }
    }

    /// The choices not in either file: what Add offers.
    public var available: [SettingListChoice] {
        switch kind {
        case .choices(let choices): choices.filter { choice in !rows.contains { $0.entry == choice.name } }
        case .map, .text, .profiles, .flags: []
        }
    }

    /// Whether `entry` is already in `file`: a new entry or a rename there would collide.
    public func contains(_ entry: String, in file: SettingPlacement) -> Bool {
        rows.contains { $0.entry == entry && $0.placement == file }
    }

    // MARK: Changes

    /// One change, as `settings.entry` sends it.
    public struct Change: Equatable, Sendable {
        public let entry: String
        public let file: SettingPlacement
        public let change: SettingEntryChange
    }

    /// A new entry, in the shared file: a map key with its value, a text item, a choice by its name, a profile that
    /// sets nothing yet (pi's defaults), or a flag by its name with its color, whose key the host makes.
    public func add(_ entry: String, value: String? = nil) -> Change? {
        let entry = entry.trimmingCharacters(in: .whitespaces)
        guard !entry.isEmpty else { return nil }
        // A flag's name is no key: the host makes one that's free.
        if case .flags(let colors) = kind {
            guard let color = value ?? colors.first?.name else { return nil }
            return Change(entry: entry, file: .shared, change: .add(Self.flag(entry, color)))
        }
        guard !contains(entry, in: .shared) else { return nil }
        let json: JSON
        switch kind {
        case .flags: return nil
        case .map(let values, _):
            guard let value = value ?? values.first?.name else { return nil }
            json = .string(value)
        case .text, .choices: json = .string(entry)
        case .profiles: json = ModelChoice.defaults.json
        }
        return Change(entry: entry, file: .shared, change: .set(json))
    }

    /// A map row's new value.
    public func setValue(_ row: Row, to value: String) -> Change? {
        guard case .map = kind, row.mapValue != value else { return nil }
        return Change(entry: row.entry, file: row.placement, change: .set(.string(value)))
    }

    /// A profile row's new models. Sent whatever the row has: the model dialog stays open over several picks, holding the
    /// row it opened on, so the one that puts the first models back differs from the file, not from that row.
    public func setModels(_ row: Row, to models: ModelChoice) -> Change? {
        guard case .profiles = kind else { return nil }
        return Change(entry: row.entry, file: row.placement, change: .set(models.json))
    }

    private static func flag(_ name: String, _ color: String) -> JSON {
        .object(["name": .string(name), "color": .string(color)])
    }

    /// A flag row's new color.
    public func setColor(_ row: Row, to color: String) -> Change? {
        guard case .flags = kind, row.flagColor != color else { return nil }
        return Change(entry: row.entry, file: row.placement, change: .set(Self.flag(row.flagName, color)))
    }

    /// A map key's, a text item's, or a profile's new name; nil when it's unchanged, empty, or taken in the row's file. A
    /// flag's is in its value: its key stays, for the sessions and shortcuts that name it.
    public func rename(_ row: Row, to name: String) -> Change? {
        let name = name.trimmingCharacters(in: .whitespaces)
        switch kind {
        case .choices: return nil
        case .flags:
            guard !name.isEmpty, name != row.flagName else { return nil }
            return Change(entry: row.entry, file: row.placement, change: .set(Self.flag(name, row.flagColor)))
        case .map, .text, .profiles: break
        }
        guard !name.isEmpty, name != row.entry, !contains(name, in: row.placement) else { return nil }
        return Change(entry: row.entry, file: row.placement, change: .rename(name))
    }

    /// A list item's option set to `value`, or not set (`nil`): the item is written with the options it sets, or as
    /// its name when it sets none.
    public func setOption(_ row: Row, _ key: String, to value: String?) -> Change? {
        guard case .choices = kind, row.options.first(where: { $0.key == key })?.set != value else { return nil }
        var table: [String: JSON] = [:]
        if case .object(let written) = row.value { table = written }
        table["name"] = .string(row.entry)
        table[key] = value.map(JSON.string)
        let json: JSON = table.count == 1 ? .string(row.entry) : .object(table)
        return Change(entry: row.entry, file: row.placement, change: .set(json))
    }

    public func remove(_ row: Row) -> Change {
        Change(entry: row.entry, file: row.placement, change: .remove)
    }

    /// The row moved to `file`; nil when it's there already, or the entry is there too.
    public func move(_ row: Row, to file: SettingPlacement) -> Change? {
        guard row.placement != file, !contains(row.entry, in: file) else { return nil }
        return Change(entry: row.entry, file: row.placement, change: .move)
    }
}
