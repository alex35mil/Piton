import Foundation

/// A widget of the session's view: an entry's `name` in `[workspace.widgets] shown`.
public enum SessionWidget: String, Sendable, CaseIterable, Identifiable {
    case work
    case appRuns = "app_runs"
    case diff, context, limits, environment

    public var id: String { rawValue }

    /// Its name in the header and in Settings.
    public var title: String {
        switch self {
        case .work: "Work"
        case .appRuns: "App Runs"
        case .diff: "Diff"
        case .context: "Context"
        case .limits: "Limits"
        case .environment: "Environment"
        }
    }

    /// Whether it has something to show of this session: without it, it's left out.
    public func shows(in context: SessionContext) -> Bool {
        switch self {
        case .environment: true
        case .work: context.work != nil
        case .appRuns: !context.appRuns.isEmpty
        case .diff: context.diff != nil
        case .context: context.context != nil
        case .limits: context.limits != nil
        }
    }

    /// Whether this session's widget shows more when extended: its mode switch shows only then. Context and Environment
    /// always draw another form; Work and Diff only when their facts hold something the default form leaves out.
    public func extends(in context: SessionContext) -> Bool {
        switch self {
        case .context, .environment: true
        case .limits, .appRuns: false
        case .work: context.work?.extendedAddsDetail ?? false
        case .diff: context.diff?.extendedAddsDetail ?? false
        }
    }
}

extension SessionContext.Work {
    /// Extended adds the plan and checks, and expands the Tasks and History summaries into lists.
    var extendedAddsDetail: Bool {
        guard let current else { return history != nil }
        return history != nil || current.plan != nil || current.pullRequest?.checks != nil || !current.children.isEmpty
    }
}

extension SessionContext.Diff {
    /// Extended adds the biggest files and a footer: how many more files, how many are uncommitted, commits ahead and
    /// behind.
    var extendedAddsDetail: Bool {
        !listed.isEmpty || files > UInt64(listed.count) || uncommitted > 0 || ahead > 0 || behind > 0
    }
}

/// A device's widgets (`[workspace.widgets] shown` in `config.client.toml`): which the session's view shows, in order, and
/// which start extended. Each entry is a widget's name, or a table with its `name` and options.
public struct SessionWidgetList: Equatable, Sendable {
    public struct Entry: Equatable, Sendable {
        public let widget: SessionWidget
        public let extended: Bool
    }

    public let entries: [Entry]

    /// Unset: every widget, in order, none extended.
    public static let all = SessionWidgetList(
        entries: SessionWidget.allCases.map { Entry(widget: $0, extended: false) })

    init(entries: [Entry]) {
        self.entries = entries
    }

    /// The setting's value: names and tables, in order, each widget once; names this app doesn't know (a newer host)
    /// are skipped. nil when it isn't a list (unset).
    public init?(_ value: JSON?) {
        guard case .array(let items)? = value else { return nil }
        var seen = Set<SessionWidget>()
        entries = items.compactMap { item -> Entry? in
            let entry: Entry?
            switch item {
            case .string(let name): entry = SessionWidget(rawValue: name).map { Entry(widget: $0, extended: false) }
            case .object(let table):
                entry = table["name"]?.string.flatMap(SessionWidget.init(rawValue:)).map { widget in
                    Entry(widget: widget, extended: table["extended"] == .bool(true))
                }
            case .null, .bool, .integer, .number, .array: entry = nil
            }
            guard let entry, seen.insert(entry.widget).inserted else { return nil }
            return entry
        }
    }

    /// The value Settings writes: a widget with no option set by its name, else a table with its name and options.
    public var json: JSON {
        .array(
            entries.map { entry in
                entry.extended
                    ? .object(["name": .string(entry.widget.rawValue), "extended": .bool(true)])
                    : .string(entry.widget.rawValue)
            })
    }

    public var widgets: [SessionWidget] { entries.map(\.widget) }

    /// The widgets that start extended.
    public var extended: Set<SessionWidget> { Set(entries.filter(\.extended).map(\.widget)) }

    /// The list with `widget` shown (added last, in its default form) or hidden.
    public func showing(_ widget: SessionWidget, _ shown: Bool) -> Self {
        let rest = entries.filter { $0.widget != widget }
        return Self(entries: shown ? rest + [Entry(widget: widget, extended: false)] : rest)
    }

    /// The list in `order`, each widget keeping how it starts. One that isn't listed stays out; a listed one `order`
    /// leaves out goes last.
    public func ordered(_ order: [SessionWidget]) -> Self {
        let named = order.compactMap { widget in entries.first { $0.widget == widget } }
        return Self(entries: named + entries.filter { !order.contains($0.widget) })
    }

    /// The list with `widget` starting extended or not; unchanged when it isn't listed. Which widgets extend is the
    /// host's to say (`SettingWidgetChoice.extends`).
    public func extending(_ widget: SessionWidget, _ extended: Bool) -> Self {
        Self(
            entries: entries.map { $0.widget == widget ? Entry(widget: widget, extended: extended) : $0 })
    }
}

/// The host's `[workspace.widgets] shown` for this device, and this device's copy of it for starting offline. Unset is every
/// widget (`SessionWidgetList.all`). A widget switched in one session is that session's alone (`SessionWidgetModes`),
/// never saved here.
public struct SessionWidgetPreferences {
    let defaults: UserDefaults

    public static let key = "workspace.widgets.shown"
    static let cacheKey = "session.shared.widgets"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The host's list for this device in a pushed state, or nil when it sets none.
    public static func widgets(in state: DaemonState) -> SessionWidgetList? {
        SessionWidgetList(state.setting(.client, key)?.value)
    }

    /// Keeps the host's list for this device, for the next offline start.
    public func cache(_ state: DaemonState) {
        switch Self.widgets(in: state).flatMap({ try? JSONEncoder().encode($0.json) }) {
        case let data?: defaults.set(data, forKey: Self.cacheKey)
        case nil: defaults.removeObject(forKey: Self.cacheKey)
        }
    }

    /// The list in effect: the host's for this device, else the last cached, else every widget.
    public func widgets(_ state: DaemonState?) -> SessionWidgetList {
        if let state { return Self.widgets(in: state) ?? .all }
        let cached = defaults.data(forKey: Self.cacheKey).flatMap { try? JSONDecoder().decode(JSON.self, from: $0) }
        return SessionWidgetList(cached) ?? .all
    }
}

/// The widgets switched in each session by their header button: that session's mode for them, for as long as the app
/// runs. A widget not switched there follows its setting, so a changed setting still reaches it.
public struct SessionWidgetModes: Equatable, Sendable {
    private var switched: [SessionKey: [SessionWidget: Bool]] = [:]

    public init() {}

    /// Whether `widget` is extended in `session`: its own mode when switched there, else the setting's.
    public func extended(_ widget: SessionWidget, in session: SessionKey, defaults: Set<SessionWidget>) -> Bool {
        switched[session]?[widget] ?? defaults.contains(widget)
    }

    /// Switches `widget` in `session` alone.
    public mutating func toggle(_ widget: SessionWidget, in session: SessionKey, defaults: Set<SessionWidget>) {
        switched[session, default: [:]][widget] = !extended(widget, in: session, defaults: defaults)
    }
}
