import PitonKit
import SwiftUI

/// A list or map setting as its editor: a per-entry setting (a map, the presets, `workers.skip`) through
/// `SettingEntries`, each row in its own file with its own scope; a list the files replace whole through `settings.set`,
/// with the setting's one scope. The generic rows draw every list and map with it.
struct SettingEditor: View {
    let store: Store
    let setting: Setting

    var body: some View {
        if let entries = SettingEntries(setting) {
            EntriesEditor(store: store, setting: setting, entries: entries)
        } else {
            WholeListEditor(store: store, setting: setting)
        }
    }
}

/// A per-entry setting's rows.
private struct EntriesEditor: View {
    let store: Store
    let setting: Setting
    let entries: SettingEntries
    @Environment(\.theme) private var theme

    var body: some View {
        switch entries.kind {
        case .map(let values, let placeholder):
            PitonMapEditor(
                title: setting.title, description: setting.description,
                values: values.map {
                    MapEditorValue(name: $0.name, title: $0.name.capitalized, description: $0.description)
                },
                placeholder: placeholder,
                rows: entries.rows.map { row in
                    MapEditorRow(
                        id: row.id, key: row.entry, value: row.mapValue ?? "", notes: notes(row),
                        muted: row.isOverridden,
                        scope: { scope(row) },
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
                        controls: { EmptyView() }, scope: { scope(row) },
                        rename: { await apply(entries.rename(row, to: $0)) }, remove: { send(entries.remove(row)) })
                },
                add: .draft(
                    placeholder: "Item", controls: { EmptyView() }, commit: { send(entries.add($0)) }, cancel: {}),
                scoped: true)
        case .choices:
            PitonListEditor(
                setting.title, description: setting.description,
                rows: entries.rows.map { row in
                    EditorRow(
                        id: row.id, text: row.entry, description: row.choice?.description, notes: notes(row),
                        muted: row.isOverridden, name: .badge,
                        controls: { options(row) }, scope: { scope(row) }, remove: { send(entries.remove(row)) })
                },
                add: entries.available.isEmpty
                    ? EditorAdd<EmptyView>.none
                    : .menu(
                        entries.available.map { choice in
                            MenuEntry(
                                id: choice.name, title: choice.name, description: choice.description,
                                run: { send(entries.add(choice.name)) })
                        }),
                scoped: true)
        }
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
    @ViewBuilder private func options(_ row: SettingEntries.Row) -> some View {
        if let choice = row.choice {
            ForEach(choice.options, id: \.key) { option in
                let effective = row.options.first { $0.key == option.key }
                let notSet =
                    "Not Set: \(effective?.value.capitalized ?? option.default.capitalized)\(source(effective))"
                PitonSelect(
                    selection: Binding(
                        get: { effective?.set ?? "" },
                        set: { send(entries.setOption(row, option.key, to: $0.isEmpty ? nil : $0)) }),
                    options: .given(
                        [SelectOption(value: "", title: notSet)]
                            + option.values.map {
                                SelectOption(value: $0.name, title: $0.name.capitalized, description: $0.description)
                            }),
                    label: .text(
                        effective?.set.map { "\(option.title): \($0.capitalized)" } ?? "\(option.title): \(notSet)"),
                    title: option.title)
            }
        }
    }

    private func source(_ option: SettingEffectiveOption?) -> String {
        switch option?.source {
        case .shared: " from Shared"
        case .local: " from Local"
        case .default, nil: " by default"
        }
    }

    private func scope(_ row: SettingEntries.Row) -> some View {
        EntryReachMenu(
            title: row.entry, placement: row.placement,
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

/// A list the files replace whole: its items as rows, each add, edit, or remove saving the whole list in the file that
/// sets it. The setting keeps its one scope, on the header row.
private struct WholeListEditor: View {
    let store: Store
    let setting: Setting

    private var items: [String] {
        guard case .array(let items) = setting.value else { return [] }
        return items.compactMap(\.string)
    }

    var body: some View {
        let items = items
        PitonListEditor(
            title: setting.title, description: setting.description, notes: SettingRowNotes(setting).notes,
            rows: items.enumerated().map { index, item in
                EditorRow<EmptyView, EmptyView>(
                    id: "\(index).\(item)", text: item, controls: { EmptyView() },
                    rename: { new in
                        let new = new.trimmingCharacters(in: .whitespaces)
                        guard !new.isEmpty else { return false }
                        var list = items
                        list[index] = new
                        return await write(list)
                    },
                    remove: {
                        var list = items
                        list.remove(at: index)
                        save(list)
                    })
            },
            add: .draft(placeholder: "Item", controls: { EmptyView() }, commit: { save(items + [$0]) }, cancel: {}),
            headerScope: { SettingReachMenu(store: store, setting: setting) }, scoped: true)
    }

    private func save(_ list: [String]) {
        Task { await write(list) }
    }

    /// Saves the whole list; whether the host took it.
    @discardableResult private func write(_ list: [String]) async -> Bool {
        await store.setSetting(setting.scope, setting.key, to: list.isEmpty ? .null : .array(list.map(JSON.string)))
    }
}
