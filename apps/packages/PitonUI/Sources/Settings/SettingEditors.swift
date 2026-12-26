import PitonKit
import SwiftUI

/// A list or map setting as its editor: a per-entry setting (a map, the presets, `workers.clone.skipped_paths`) through
/// `SettingEntries`, each row in its own file with its own scope; a list the files replace whole (of text, of pairs, the
/// session's widgets) through `settings.set`, with the setting's one scope. The generic rows draw every list and map with
/// it.
struct SettingEditor: View {
    let store: Store
    let setting: Setting

    var body: some View {
        if let entries = SettingEntries(setting) {
            EntriesEditor(store: store, setting: setting, entries: entries)
        } else {
            switch setting.valueType {
            case .textPairs(let first, let second):
                PairListEditor(store: store, setting: setting, placeholders: (first, second))
            case .sessionWidgets(let widgets):
                WidgetListEditor(store: store, setting: setting, choices: widgets)
            case .textList, .bool, .text, .commandLine, .integer, .integerOrWord, .duration, .choice, .choiceList, .map,
                .models,
                .modelProfiles, .flags, .token:
                WholeListEditor(store: store, setting: setting)
            }
        }
    }
}

/// A per-entry setting's rows.
private struct EntriesEditor: View {
    let store: Store
    let setting: Setting
    let entries: SettingEntries
    /// The color of the flag being added.
    @State private var draftColor: String?
    @Environment(\.theme) private var theme

    var body: some View {
        switch entries.kind {
        case .map(let values, let placeholder):
            PitonMapEditor(
                title: setting.title, description: setting.description,
                values: values.map {
                    MapEditorValue(name: $0.name, title: $0.title, description: $0.description)
                },
                placeholder: placeholder,
                rows: entries.rows.map { row in
                    MapEditorRow(
                        id: row.id, key: row.entry, value: row.mapValue ?? "", notes: notes(row),
                        muted: row.isOverridden,
                        scope: scope(row),
                        rename: { await apply(entries.rename(row, to: $0)) },
                        setValue: { send(entries.setValue(row, to: $0)) },
                        remove: { send(entries.remove(row)) })
                },
                scoped: true, add: { key, value in send(entries.add(key, value: value)) })
        case .text:
            PitonListEditor(
                setting.title, description: setting.description,
                rows: entries.rows.map { row in
                    EditorRow(
                        id: row.id, text: row.entry, notes: notes(row), muted: row.isOverridden,
                        name: .field(rename: { await apply(entries.rename(row, to: $0)) }), scope: scope(row),
                        remove: { send(entries.remove(row)) })
                },
                add: .draft(
                    placeholder: "Item", commit: { send(entries.add($0)) }, cancel: {}),
                scoped: true)
        case .profiles:
            PitonListEditor(
                setting.title, description: setting.description,
                rows: entries.rows.map { row in
                    let control = SettingModelControl(
                        store: store, source: .profile, choice: row.models,
                        save: { send(entries.setModels(row, to: $0.choice)) })
                    return EditorRow(
                        id: row.id, text: row.entry, notes: notes(row), muted: row.isOverridden,
                        name: .field(rename: { await apply(entries.rename(row, to: $0)) }),
                        trailing: .control(AnyView(control), value: control.summary), scope: scope(row),
                        remove: { send(entries.remove(row)) })
                },
                add: .draft(placeholder: "Name", commit: { send(entries.add($0)) }, cancel: {}),
                scoped: true)
        case .flags(let colors):
            let first = colors.first?.name ?? ""
            PitonListEditor(
                setting.title, description: setting.description,
                rows: entries.rows.map { row in
                    EditorRow(
                        id: row.id, text: row.flagName, notes: notes(row), muted: row.isOverridden,
                        name: .field(rename: { await apply(entries.rename(row, to: $0)) }),
                        trailing: .selects(
                            [
                                colorSelect(
                                    colors,
                                    Binding(get: { row.flagColor }, set: { send(entries.setColor(row, to: $0)) }))
                            ], value: colors.title(row.flagColor)),
                        scope: scope(row), remove: { send(entries.remove(row)) })
                },
                add: .draft(
                    placeholder: "On Hold",
                    selects: [colorSelect(colors, Binding(get: { draftColor ?? first }, set: { draftColor = $0 }))],
                    commit: { name in
                        send(entries.add(name, value: draftColor ?? first))
                        draftColor = nil
                    },
                    cancel: { draftColor = nil }),
                scoped: true)
        case .choices:
            PitonListEditor(
                setting.title, description: setting.description,
                rows: entries.rows.map { row in
                    EditorRow(
                        id: row.id, text: row.entry, description: row.choice?.description, notes: notes(row),
                        muted: row.isOverridden, name: .badge,
                        trailing: .selects(selects(row)),
                        scope: scope(row), remove: { send(entries.remove(row)) })
                },
                add: entries.available.isEmpty
                    ? EditorAdd.none
                    : .menu(
                        entries.available.map { choice in
                            MenuEntry(
                                id: choice.name, title: choice.name, description: choice.description,
                                run: { send(entries.add(choice.name)) })
                        }),
                scoped: true)
        }
    }

    /// A flag's color, by its name: the theme's own shade of it is what shows.
    private func colorSelect(_ colors: [SettingChoice], _ color: Binding<String>) -> SettingSelect {
        SettingSelect(
            selection: color, options: colors.map { SelectOption(value: $0.name, title: $0.title) },
            label: colors.title(color.wrappedValue))
    }

    /// Why a row isn't (wholly) in effect.
    private func notes(_ row: SettingEntries.Row) -> [SettingNote] {
        switch row.overridden {
        case .no: []
        case .whole: [.note("Overridden by Local", nil)]
        case .options(let keys):
            [.note("\(keys.map(optionTitle(row)).joined(separator: ", ")) overridden by Local", nil)]
        }
    }

    private func optionTitle(_ row: SettingEntries.Row) -> (String) -> String {
        { key in row.choice?.options.first { $0.key == key }?.title ?? key }
    }

    /// A list item's options, each a select of its values and Not Set, whose title says the value in effect.
    private func selects(_ row: SettingEntries.Row) -> [SettingSelect] {
        (row.choice?.options ?? []).map { option in
            let effective = row.options.first { $0.key == option.key }
            let notSet = "Not Set: \(option.values.title(effective?.value ?? option.default))\(source(effective))"
            return SettingSelect(
                title: option.title,
                selection: Binding(
                    get: { effective?.set ?? "" },
                    set: { send(entries.setOption(row, option.key, to: $0.isEmpty ? nil : $0)) }),
                options: [SelectOption(value: "", title: notSet)]
                    + option.values.map {
                        SelectOption(value: $0.name, title: $0.title, description: $0.description)
                    },
                label: effective?.set.map(option.values.title) ?? notSet)
        }
    }

    private func source(_ option: SettingEffectiveOption?) -> String {
        switch option?.source {
        case .shared: " from Shared"
        case .local: " from Local"
        case .default, nil: " by default"
        }
    }

    private func scope(_ row: SettingEntries.Row) -> SettingRowScope<EntryReachMenu> {
        SettingRowScope(
            entry: row.entry, placement: row.placement,
            move: { file in entries.move(row, to: file) != nil ? { send(entries.move(row, to: file)) } : nil })
    }

    private func send(_ change: SettingEntries.Change?) {
        Task { await apply(change) }
    }

    /// Sends `change`; whether the host took it (false when there's nothing to change).
    private func apply(_ change: SettingEntries.Change?) async -> Bool {
        guard let change else { return false }
        return await store.changeSettingEntry(
            entries.scope, entries.key, entry: change.entry, file: change.file, change: change.change)
    }
}

/// A list the files replace whole: its items as rows (`SettingList`), each add, edit, or remove saving the whole list in
/// the file that sets it. The setting keeps its one scope, on the header row.
private struct WholeListEditor: View {
    let store: Store
    let setting: Setting

    var body: some View {
        let list = SettingList(setting)
        PitonListEditor(
            title: setting.title, description: setting.description, notes: SettingRowNotes(setting).notes,
            rows: list.rows.map { row in
                EditorRow<EmptyView>(
                    id: row.id, text: row.text,
                    name: .field(rename: { new in
                        guard let changed = list.replacing(row, with: new) else { return false }
                        return await write(changed)
                    }),
                    remove: { save(list.removing(row)) })
            },
            add: .draft(placeholder: "Item", commit: { save(list.adding($0)) }, cancel: {}),
            headerScope: SettingRowScope(setting, store: store), reset: SettingReset(setting, store: store),
            scoped: true)
    }

    private func save(_ list: [String]) {
        Task { await write(list) }
    }

    /// Saves the whole list; whether the host took it.
    @discardableResult private func write(_ list: [String]) async -> Bool {
        await store.changeSetting(setting, to: list.isEmpty ? .null : .array(list.map(JSON.string)))
    }
}

/// A list of pairs the files replace whole (a run's verbs): each pair as two fields, saved together. As with a list of
/// text, each change saves the whole list in the file that sets it. The same pair may be in it twice.
private struct PairListEditor: View {
    let store: Store
    let setting: Setting
    let placeholders: (String, String)

    private struct Pair {
        let first: String
        let second: String
    }

    private var pairs: [Pair] {
        guard case .array(let items) = setting.value else { return [] }
        return items.compactMap { item in
            guard case .array(let halves) = item, halves.count == 2, let first = halves[0].string,
                let second = halves[1].string
            else { return nil }
            return Pair(first: first, second: second)
        }
    }

    var body: some View {
        let pairs = pairs
        PitonListEditor(
            title: setting.title, description: setting.description, notes: SettingRowNotes(setting).notes,
            rows: pairs.enumerated().map { index, pair in
                EditorRow<EmptyView>(
                    id: "\(index).\(pair.first).\(pair.second)", text: pair.first,
                    name: .pair(
                        second: pair.second,
                        change: { first, second in
                            let first = first.trimmingCharacters(in: .whitespaces)
                            let second = second.trimmingCharacters(in: .whitespaces)
                            guard !first.isEmpty, !second.isEmpty else { return false }
                            var list = pairs
                            list[index] = Pair(first: first, second: second)
                            return await write(list)
                        }),
                    remove: {
                        var list = pairs
                        list.remove(at: index)
                        Task { await write(list) }
                    })
            },
            add: .pair(
                first: placeholders.0, second: placeholders.1,
                commit: { first, second in
                    Task { await write(pairs + [Pair(first: first, second: second)]) }
                }),
            headerScope: SettingRowScope(setting, store: store), reset: SettingReset(setting, store: store),
            scoped: true)
    }

    /// Saves the whole list; whether the host took it.
    @discardableResult private func write(_ list: [Pair]) async -> Bool {
        await store.changeSetting(
            setting,
            to: list.isEmpty ? .null : .array(list.map { .array([.string($0.first), .string($0.second)]) }))
    }
}

/// The session's widgets: the ones shown, in order, each with how it starts when it extends; Add offers the hidden ones.
/// Each change writes the whole list to the device section in effect here (every device when none is yet). Unset is every
/// widget, so a list with none left is written empty, not removed.
private struct WidgetListEditor: View {
    let store: Store
    let setting: Setting
    let choices: [SettingWidgetChoice]

    var body: some View {
        let list = SessionWidgetList(setting.value) ?? .all
        PitonListEditor(
            title: setting.title, description: setting.description, notes: SettingRowNotes(setting).notes,
            rows: list.widgets.map { widget in
                let choice = choices.first { $0.name == widget.rawValue }
                return EditorRow<EmptyView>(
                    id: widget.rawValue, text: Self.title(widget), description: choice?.description, name: .badge,
                    trailing: choice?.extends == true ? .selects([starts(widget, list)]) : .none,
                    details: AnyView(WidgetSettings(store: store, section: setting.place.section, widget: widget)),
                    remove: { write(list.showing(widget, false)) })
            },
            add: add(list), headerScope: SettingRowScope(setting, store: store),
            reset: SettingReset(setting, store: store), scoped: true,
            reorder: { order in
                await store.changeSetting(
                    setting, to: list.ordered(order.compactMap(SessionWidget.init(rawValue:))).json)
            })
    }

    /// The hidden widgets this app can draw.
    private func add(_ list: SessionWidgetList) -> EditorAdd {
        let hidden = choices.compactMap { choice -> MenuEntry? in
            guard let widget = SessionWidget(rawValue: choice.name), !list.widgets.contains(widget) else { return nil }
            return MenuEntry(
                id: choice.name, title: Self.title(widget), description: choice.description,
                run: { write(list.showing(widget, true)) })
        }
        return hidden.isEmpty ? .none : .menu(hidden)
    }

    private func starts(_ widget: SessionWidget, _ list: SessionWidgetList) -> SettingSelect {
        SettingSelect(
            title: "Starts",
            selection: Binding(
                get: { list.extended.contains(widget) }, set: { write(list.extending(widget, $0)) }),
            options: [SelectOption(value: false, title: "Default"), SelectOption(value: true, title: "Extended")])
    }

    private static func title(_ widget: SessionWidget) -> String { widget.rawValue.capitalized }

    private func write(_ list: SessionWidgetList) {
        Task { await store.changeSetting(setting, to: list.json) }
    }
}
