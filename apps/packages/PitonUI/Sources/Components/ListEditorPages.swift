import SwiftUI

/// A list editor's page on a compact width (`PitonListEditor`'s row opens it): its entries as rows, each opening its own
/// page, then Add, and the scope and Reset of a list that is one value.
struct ListEditorPage<Scope: View, HeaderScope: View>: View {
    let editor: PitonListEditor<Scope, HeaderScope>

    var body: some View {
        PitonPage(editor.title) {
            PitonSection(footer: editor.description) {
                ForEach(editor.notes, id: \.self) { note in
                    SettingNoteView(note: note)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .settingRowFrame()
                }
                if editor.rows.isEmpty { PitonSettingRow("No Entries") }
                ForEach(editor.rows) { row in
                    PitonSettingRow(
                        row.text, notes: row.notes,
                        trailing: .page(row.value) { AnyView(EditorEntryPage(row: row)) }
                    )
                    .opacity(row.muted ? 0.55 : 1)
                }
            }
            add
            if let sections = editor.headerScope?.sections { sections() }
            if let reset = editor.reset {
                PitonSection { PitonSettingRow(reset.title, trailing: .action(.danger, run: reset.run)) }
            }
        }
    }

    @ViewBuilder private var add: some View {
        switch editor.add {
        case .none:
            EmptyView()
        case .draft(let placeholder, let selects, let commit, let cancel):
            addRow(
                EditorDraftPage(
                    title: addTitle, placeholder: placeholder, selects: selects, commit: commit, clear: cancel))
        case .menu(let entries):
            addRow(EditorChoicePage(title: addTitle, entries: entries))
        }
    }

    private var addTitle: String { "Add to \(editor.title)" }

    private func addRow(_ page: some View) -> some View {
        PitonSection { PitonSettingRow("Add", trailing: .page(nil) { AnyView(page) }) }
    }
}

/// What a list doesn't have yet, each with what it is: a tap adds it and goes back to the list. The regular width's Add
/// menu, as a page.
struct EditorChoicePage: View {
    let title: String
    let entries: [MenuEntry]
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        PitonPage(title) {
            PitonSection {
                ForEach(entries) { entry in
                    PitonSettingRow(
                        entry.title, description: entry.description,
                        trailing: SettingTrailing<EmptyView>.choice(chosen: false) {
                            entry.run()
                            dismiss()
                        })
                }
            }
        }
    }
}

/// One entry's page: its name as a field when it may be renamed (else it's only the page's title), its notes, each
/// select's options as a list, its scope, and Remove. Renaming, moving, or removing it goes back to the list: it's
/// another entry then, or none.
struct EditorEntryPage<Scope: View>: View {
    let row: EditorRow<Scope>
    @State private var text = ""
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        PitonPage(row.text) {
            if hasPanel {
                PitonSection(footer: row.description) {
                    if let rename = row.rename { name(rename) }
                    if !row.notes.isEmpty {
                        VStack(alignment: .leading, spacing: theme.space.xs) {
                            ForEach(row.notes, id: \.self) { SettingNoteView(note: $0) }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .settingRowFrame()
                    }
                }
            } else if let description = row.description {
                // Nothing to change or note: what it is, on the panel itself.
                PitonSection {
                    SettingNoteView(note: .note(description, nil))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .settingRowFrame()
                }
            }
            SelectSections(selects: row.selects)
            if let sections = row.scope?.sections { sections() }
            PitonSection {
                PitonSettingRow(
                    "Remove",
                    trailing: .action(.danger) {
                        row.remove()
                        dismiss()
                    })
            }
        }
        .onChange(of: row.text, initial: true) { _, new in text = new }
    }

    /// Whether the entry has anything to edit or note.
    private var hasPanel: Bool { row.rename != nil || !row.notes.isEmpty }

    private func name(_ rename: @escaping (String) async -> Bool) -> some View {
        HStack(spacing: theme.space.s) {
            PitonTextField("", text: $text, mono: true)
                .onSubmit { submit(rename) }
            Button("Save") { submit(rename) }
                .buttonStyle(PitonButton(.outline, size: .s))
                .disabled(text == row.text)
        }
        .settingRowFrame()
    }

    private func submit(_ rename: @escaping (String) async -> Bool) {
        guard text != row.text else { return }
        let typed = text
        Task {
            // Refused or unchanged: show what the file has, not what was typed.
            if await rename(typed) { dismiss() } else { text = row.text }
        }
    }
}

/// Each select's options as a section of choices, under its title.
private struct SelectSections: View {
    let selects: [SettingSelect]

    var body: some View {
        ForEach(Array(selects.enumerated()), id: \.offset) { _, select in
            PitonSection(select.title) { SettingSelectChoices(select: select) }
        }
    }
}

/// A new entry's page: its name and its selects' options, saved together with Add; going back drops it.
private struct EditorDraftPage: View {
    let title: String
    let placeholder: String
    let selects: [SettingSelect]
    let commit: (String) -> Void
    /// Clears what a draft left before put in the selects.
    let clear: () -> Void
    @State private var text = ""
    @State private var started = false
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss

    private var trimmed: String { text.trimmingCharacters(in: .whitespaces) }

    var body: some View {
        PitonPage(title) {
            PitonSection {
                PitonTextField(placeholder, text: $text, mono: true, focusOnAppear: true)
                    .onSubmit(save)
                    .settingRowFrame()
            }
            SelectSections(selects: selects)
            PitonSection {
                PitonSettingRow("Add", trailing: .action(.accent, run: save))
                    .disabled(trimmed.isEmpty)
            }
        }
        // Once per draft, as it opens: the page also disappears and comes back with its tab, which keeps the draft.
        .onAppear {
            if !started { clear() }
            started = true
        }
    }

    private func save() {
        guard !trimmed.isEmpty else { return }
        commit(trimmed)
        dismiss()
    }
}
