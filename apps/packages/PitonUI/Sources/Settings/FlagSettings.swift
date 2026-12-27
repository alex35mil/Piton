import PitonKit
import SwiftUI

/// The flags' editor (`FlagEntries`): every flag in the order it's offered, a default one too, with its name, short name,
/// color, priority, and, once a file has it, its scope; adding one takes the same. A removed default stays listed, to restore. Removing one that sessions have
/// asks what they get instead. Dragging a row changes the order.
struct FlagsEditor: View {
    let store: Store
    let setting: Setting
    let flags: FlagEntries
    /// The color and priority of the flag being added.
    @State private var newColor = Self.newLook.color
    @State private var newPriority = Self.newLook.priority
    private static let newLook = (color: FlagColor.green, priority: FlagPriority.normal)
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme

    var body: some View {
        PitonListEditor<EntryReachMenu, EmptyView>(
            title: setting.title, description: setting.description, rows: flags.rows.map(row),
            add: .stacked(
                leading: [colorSelect($newColor), prioritySelect($newPriority)], first: "Name", second: "Short Name",
                commit: { name, short in
                    send(flags.add(name, short: short, color: newColor, priority: newPriority))
                    resetNew()
                }, cancel: resetNew),
            scoped: true,
            reorder: { ids in
                guard let order = store.daemon?.setting(.host, FlagEntries.orderKey) else { return false }
                let changed = flags.ordered(ids)
                // Only an overridden row moved: nothing to save.
                guard changed != flags.ordered(flags.rows.map(\.id)) else { return false }
                return await store.changeSetting(order, to: changed)
            })
    }

    private func resetNew() { (newColor, newPriority) = Self.newLook }

    private func row(_ row: FlagEntries.Row) -> EditorRow<EntryReachMenu> {
        let overridden: [SettingNote] = row.isOverridden ? [.note("Overridden by Local", nil)] : []
        switch row.state {
        case .flag(let kind):
            return EditorRow(
                id: row.id, text: kind.name, notes: overridden, muted: row.isOverridden,
                name: .pair(
                    second: kind.short ?? "", placeholder: "Short Name", stacked: true,
                    change: { await apply(flags.rename(row, to: $0, short: $1)) }),
                leading: [
                    colorSelect(Binding(get: { kind.color }, set: { send(flags.setColor(row, to: $0)) })),
                    prioritySelect(Binding(get: { kind.priority }, set: { send(flags.setPriority(row, to: $0)) })),
                ],
                scope: scope(row), remove: { remove(row) })
        case .removed:
            return EditorRow(
                id: row.id, text: row.name, notes: overridden + [.note("Removed", nil)], muted: true,
                scope: scope(row), end: .restore, remove: { send(flags.restore(row)) })
        }
    }

    /// A flag's color, shown as the flag in the theme's own shade of it.
    private func colorSelect(_ color: Binding<FlagColor>) -> SettingSelect {
        SettingSelect(
            title: "Color", selection: text(color),
            options: flags.colors.map {
                SelectOption(
                    value: $0.name, title: $0.title,
                    symbol: FlagColor(rawValue: $0.name).map {
                        ColoredSymbol(name: FlagSymbol.name, color: theme.color($0.token))
                    })
            },
            label: flags.colors.title(color.wrappedValue.rawValue))
    }

    /// Where Switch Session lists the sessions with the flag.
    private func prioritySelect(_ priority: Binding<FlagPriority>) -> SettingSelect {
        SettingSelect(
            title: "Priority", selection: text(priority),
            options: flags.priorities.map { choice in
                SelectOption(
                    value: choice.name, title: choice.title,
                    description: FlagPriority(rawValue: choice.name).map(Self.place),
                    symbol: FlagPriority(rawValue: choice.name).map {
                        ColoredSymbol(name: Self.symbol($0), color: theme.secondary)
                    })
            }, label: flags.priorities.title(priority.wrappedValue.rawValue))
    }

    private static func symbol(_ priority: FlagPriority) -> String {
        switch priority {
        case .high: "chevron.up.circle"
        case .normal: "smallcircle.filled.circle"
        case .low: "chevron.down.circle"
        }
    }

    private static func place(_ priority: FlagPriority) -> String {
        switch priority {
        case .high: "In Switch Session, above all but the unread"
        case .normal: "In Switch Session, where it'd be without a flag"
        case .low: "In Switch Session, below all others"
        }
    }

    private func text<Choice: RawRepresentable<String>>(_ choice: Binding<Choice>) -> Binding<String> {
        Binding(
            get: { choice.wrappedValue.rawValue },
            set: { if let chosen = Choice(rawValue: $0) { choice.wrappedValue = chosen } })
    }

    /// Its file; a default no file sets shows it's one.
    private func scope(_ row: FlagEntries.Row) -> SettingRowScope<EntryReachMenu> {
        SettingRowScope(
            entry: row.name, placement: row.placement,
            move: { file in flags.move(row, to: file) != nil ? { send(flags.move(row, to: file)) } : nil })
    }

    private func remove(_ row: FlagEntries.Row) {
        let change = flags.remove(row)
        let sessions = flags.isGoneWithout(row) ? store.flagged(row.key) : 0
        guard sessions > 0 else { return send(change) }
        actions.removeFlag(row.key, name: row.name, sessions: sessions) { await apply(change) }
    }

    private func send(_ change: SettingEntries.Change?) {
        Task { await apply(change) }
    }

    /// Sends `change`; whether the host took it (false when there's nothing to change).
    @discardableResult
    private func apply(_ change: SettingEntries.Change?) async -> Bool {
        guard let change else { return false }
        return await store.changeSettingEntry(
            setting.scope, setting.key, entry: change.entry, file: change.file, change: change.change)
    }
}

/// What the sessions with a removed flag get in its place.
enum FlagReplacement: Hashable {
    /// Another flag, by its key, with the note they have.
    case flag(String)
    case nothing
    /// Only the note, under a gray flag without a name.
    case note
}

/// Asks what the sessions with a flag get as it's removed.
struct RemoveFlagDialog: View {
    let name: String
    let sessions: Int
    let others: [SessionFlagKind]
    let close: () -> Void
    let remove: (FlagReplacement) -> Void
    @State private var instead: FlagReplacement
    @Environment(\.theme) private var theme

    init(
        name: String, sessions: Int, others: [SessionFlagKind], close: @escaping () -> Void,
        remove: @escaping (FlagReplacement) -> Void
    ) {
        self.name = name
        self.sessions = sessions
        self.others = others
        self.close = close
        self.remove = remove
        // What loses nothing.
        _instead = State(initialValue: .note)
    }

    var body: some View {
        PitonDialog(
            title: "Remove Flag",
            message:
                "\(sessions == 1 ? "1 session has" : "\(sessions) sessions have") the flag \u{201c}\(name)\u{201d}. Choose what to replace it with.",
            actions: [DialogAction(title: "Remove", role: .danger, primary: true) { remove(instead) }],
            content: PitonFilterChips(selection: $instead, chips: chips, wraps: true),
            cancel: close)
    }

    private var chips: [PitonFilterChips<FlagReplacement>.Chip] {
        [.init(value: .note, title: "Note Only", symbol: .init(name: "flag", color: theme.secondary))]
            + others.map {
                .init(
                    value: .flag($0.key), title: $0.name,
                    symbol: .init(name: FlagSymbol.name, color: theme.color($0.color.token)))
            } + [.init(value: .nothing, title: "No Flag")]
    }
}
