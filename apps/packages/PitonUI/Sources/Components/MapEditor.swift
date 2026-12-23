import SwiftUI

/// One value a map editor's rows choose from: its name as written, its title, and an optional line saying what it does.
struct MapEditorValue: Hashable {
    let name: String
    let title: String
    var description: String?
}

/// One row of a map editor: a key and its value, plus what every list editor row has.
struct MapEditorRow<Scope: View>: Identifiable {
    let id: String
    let key: String
    let value: String
    var notes: [SettingNote] = []
    var muted = false
    var scope: SettingRowScope<Scope>?
    /// The key renamed; whether it took effect.
    let rename: (String) async -> Bool
    let setValue: (String) -> Void
    let remove: () -> Void
}

/// A map edited as rows in a settings section: the list editor (`PitonListEditor`) with each row's key edited in place
/// and its value a select of `values`, each with its description. Add appends a draft row with both a key field and
/// the value select, saved together: nothing is written until the key is committed with its chosen value.
struct PitonMapEditor<Scope: View>: View {
    let title: String
    var description: String?
    let values: [MapEditorValue]
    /// An example key, for the draft's empty field.
    let placeholder: String
    let rows: [MapEditorRow<Scope>]
    let scoped: Bool
    let add: (_ key: String, _ value: String) -> Void
    @State private var draftValue: String?

    var body: some View {
        PitonListEditor(
            title, description: description,
            rows: rows.map { row in
                EditorRow(
                    id: row.id, text: row.key, notes: row.notes, muted: row.muted,
                    name: .field(rename: row.rename),
                    trailing: .selects(
                        [select(Binding(get: { row.value }, set: { row.setValue($0) }))], value: title(row.value)),
                    scope: row.scope, remove: row.remove)
            },
            add: .draft(
                placeholder: placeholder,
                selects: [
                    select(Binding(get: { draftValue ?? values.first?.name ?? "" }, set: { draftValue = $0 }))
                ],
                commit: { key in
                    add(key, draftValue ?? values.first?.name ?? "")
                    draftValue = nil
                },
                cancel: { draftValue = nil }),
            scoped: scoped)
    }

    private func title(_ value: String) -> String {
        values.first { $0.name == value }?.title ?? value
    }

    private func select(_ value: Binding<String>) -> SettingSelect {
        SettingSelect(
            selection: value,
            options: values.map { SelectOption(value: $0.name, title: $0.title, description: $0.description) },
            label: title(value.wrappedValue))
    }
}
