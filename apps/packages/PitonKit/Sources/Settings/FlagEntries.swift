import Foundation

/// The user's flags as Settings lists and changes them: the model of their editor. Every flag is a row, in the order the
/// host offers them: the user's (`orderKey`), else the defaults, which are in no file until they're changed or removed, then
/// the user's own. A flag in
/// both files is two rows, as in `SettingEntries`.
public struct FlagEntries: Equatable, Sendable {
    /// Where a row comes from.
    public enum Source: Equatable, Sendable {
        /// A default no file sets.
        case standard
        /// An entry of one file.
        case file(SettingEntries.Row)
    }

    /// What a row says about its flag.
    public enum State: Equatable, Sendable {
        case flag(SessionFlagKind)
        /// The user removed it (`false` in the file).
        case removed
    }

    public struct Row: Equatable, Sendable, Identifiable {
        public let key: String
        public let source: Source
        public let state: State
        /// Its name, a removed one's too.
        public let name: String

        public var id: String {
            switch source {
            // What it'll be once it's changed, in the shared file: it's still the same row then.
            case .standard: "\(SettingPlacement.shared.rawValue).\(key)"
            case .file(let row): row.id
            }
        }

        /// Its file; nil for a default no file sets.
        public var placement: SettingPlacement? {
            switch source {
            case .standard: nil
            case .file(let row): row.placement
            }
        }

        /// Not in effect: the local file sets the same flag.
        public var isOverridden: Bool {
            switch source {
            case .standard: false
            case .file(let row): row.isOverridden
            }
        }
    }

    /// The setting that has the order: the flags' keys, the first ones first.
    public static let orderKey = "sessions.flag_order"

    public let rows: [Row]
    public let colors: [SettingChoice]
    public let priorities: [SettingChoice]
    public let defaults: [SessionFlagKind]

    /// The rows of `setting`, or nil when it isn't the flags. `order`: the value of the setting that orders them.
    public init?(_ setting: Setting, order: JSON? = nil) {
        guard case .flags(let colors, let priorities, let defaults) = setting.valueType,
            let entries = SettingEntries(setting)
        else {
            return nil
        }
        self.colors = colors
        self.priorities = priorities
        self.defaults = defaults
        let standard = { (key: String) in defaults.first { $0.key == key } }
        let filed = { (row: SettingEntries.Row) -> Row in
            let kind = Self.kind(row, defaults)
            // A removed one is still named: as the default, or as the other file has it.
            let other = entries.rows.first { $0.entry == row.entry && $0.id != row.id }.flatMap {
                Self.kind($0, defaults)
            }
            return Row(
                key: row.entry, source: .file(row), state: kind.map(State.flag) ?? .removed,
                name: (kind ?? other ?? standard(row.entry))?.name ?? row.entry)
        }
        let changed = defaults.flatMap { kind in
            let own = entries.rows.filter { $0.entry == kind.key }.map(filed)
            return own.isEmpty ? [Row(key: kind.key, source: .standard, state: .flag(kind), name: kind.name)] : own
        }
        let unordered = changed + entries.rows.filter { standard($0.entry) == nil }.map(filed)
        let keys: [String] =
            switch order {
            case .array(let items)?: items.compactMap(\.string)
            case .null?, .bool?, .integer?, .number?, .string?, .object?, nil: []
            }
        // As the host orders them: the ones it names, then the rest as they were.
        rows = unordered.enumerated().sorted { a, b in
            let place = { (row: Row) in keys.firstIndex(of: row.key) ?? keys.count }
            return (place(a.element), a.offset) < (place(b.element), b.offset)
        }.map(\.element)
    }

    /// What an entry of a file says; nil for `false`. One without a priority has the default flag's of its
    /// key, as the host reads it.
    private static func kind(_ row: SettingEntries.Row, _ defaults: [SessionFlagKind]) -> SessionFlagKind? {
        guard let name = row.value["name"]?.string, let color = row.value["color"]?.string.flatMap(FlagColor.init)
        else { return nil }
        return SessionFlagKind(
            key: row.entry, name: name, short: row.value["short"]?.string, color: color,
            priority: row.value["priority"]?.string.flatMap(FlagPriority.init)
                ?? defaults.first { $0.key == row.entry }?.priority ?? .normal)
    }

    // MARK: Changes

    /// A new flag, in the shared file: the host makes its key from the name. An empty short name is none.
    public func add(_ name: String, short: String, color: FlagColor, priority: FlagPriority)
        -> SettingEntries.Change?
    {
        let name = name.trimmingCharacters(in: .whitespaces)
        guard !name.isEmpty else { return nil }
        return .init(
            entry: name, file: .shared, change: .add(json(nil, name, short: short, color: color, priority: priority)))
    }

    /// A row's new names; an empty short one is none. Nil when nothing changes, or the name is empty.
    public func rename(_ row: Row, to name: String, short: String) -> SettingEntries.Change? {
        let name = name.trimmingCharacters(in: .whitespaces)
        let short = short.trimmingCharacters(in: .whitespaces)
        guard case .flag(let kind) = row.state, !name.isEmpty, name != kind.name || short != kind.short ?? "" else {
            return nil
        }
        return set(row, json(row.key, name, short: short, color: kind.color, priority: kind.priority))
    }

    public func setColor(_ row: Row, to color: FlagColor) -> SettingEntries.Change? {
        guard case .flag(let kind) = row.state, kind.color != color else { return nil }
        return set(row, json(row.key, kind.name, short: kind.short, color: color, priority: kind.priority))
    }

    public func setPriority(_ row: Row, to priority: FlagPriority) -> SettingEntries.Change? {
        guard case .flag(let kind) = row.state, kind.priority != priority else { return nil }
        return set(row, json(row.key, kind.name, short: kind.short, color: kind.color, priority: priority))
    }

    /// Removes a row's flag: a default is turned off where it's set, and the user's own leaves its file. A row that
    /// isn't in effect only leaves its file.
    public func remove(_ row: Row) -> SettingEntries.Change {
        let isDefault = defaults.contains { $0.key == row.key }
        return isDefault && !row.isOverridden
            ? set(row, .bool(false)) : .init(entry: row.key, file: row.placement ?? .shared, change: .remove)
    }

    /// Puts a removed flag back, as it was before: the entry that turned it off goes.
    public func restore(_ row: Row) -> SettingEntries.Change? {
        guard case .removed = row.state else { return nil }
        return .init(entry: row.key, file: row.placement ?? .shared, change: .remove)
    }

    /// The order setting's value for these rows' ids in a new order. A flag in both files is where its first row is.
    public func ordered(_ ids: [String]) -> JSON {
        let keys = ids.compactMap { id in rows.first { $0.id == id }?.key }
        return .array(
            keys.enumerated().filter { keys.firstIndex(of: $0.element) == $0.offset }.map { .string($0.element) })
    }

    /// Whether removing `row` leaves no flag of its key, so the sessions that have it lose its name and color.
    public func isGoneWithout(_ row: Row) -> Bool {
        guard case .flag = row.state, !row.isOverridden else { return false }
        return defaults.contains { $0.key == row.key } || !rows.contains { $0.key == row.key && $0.id != row.id }
    }

    /// The row moved to `file`; nil when no file has it, it's there already, or the flag is there too.
    public func move(_ row: Row, to file: SettingPlacement) -> SettingEntries.Change? {
        guard let placement = row.placement, placement != file,
            !rows.contains(where: { $0.key == row.key && $0.placement == file })
        else { return nil }
        return .init(entry: row.key, file: placement, change: .move)
    }

    private func set(_ row: Row, _ value: JSON) -> SettingEntries.Change {
        .init(entry: row.key, file: row.placement ?? .shared, change: .set(value))
    }

    /// A flag as the file has it: its priority only when it isn't what it'd be without one.
    private func json(_ key: String?, _ name: String, short: String?, color: FlagColor, priority: FlagPriority) -> JSON
    {
        var fields: [String: JSON] = ["name": .string(name), "color": .string(color.rawValue)]
        if let short = short?.trimmingCharacters(in: .whitespaces), !short.isEmpty { fields["short"] = .string(short) }
        if priority != defaults.first(where: { $0.key == key })?.priority ?? .normal {
            fields["priority"] = .string(priority.rawValue)
        }
        return .object(fields)
    }
}
