import SwiftUI

/// A list editor's page on a compact width (`PitonListEditor`'s row opens it): its entries as rows, each opening its own
/// page (dragged by a handle beside it, in a list whose order matters), then Add, and the scope and Reset of a list that
/// is one value.
struct ListEditorPage<Scope: View, HeaderScope: View>: View {
    let editor: PitonListEditor<Scope, HeaderScope>
    @State private var reordering = RowReorder()
    @Environment(\.theme) private var theme

    var body: some View {
        let shown = reordering.shown(editor.rows)
        let order = shown.map(\.id)
        PitonPage(editor.title) {
            PitonSection(footer: editor.description) {
                ForEach(editor.notes, id: \.self) { note in
                    SettingNoteView(note: note)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .settingRowFrame()
                }
                if editor.rows.isEmpty { PitonSettingRow("No Entries") }
                ForEach(shown) { row in
                    HStack(spacing: 0) {
                        // Beside the row, not in it: the row's tap opens the entry's page.
                        if let save = editor.reorder {
                            RowReorderHandle(
                                reorder: reordering, id: row.id, title: row.text, order: order, save: save
                            )
                            .padding(.leading, theme.space.m)
                        }
                        PitonSettingRow(
                            row.text, notes: row.notes,
                            trailing: .page(row.shownValue) { AnyView(EditorEntryPage(row: row)) }
                        )
                        .opacity(row.muted ? 0.55 : 1)
                    }
                    .reordered(row.id, in: order, by: reordering)
                }
            }
            add
            if let sections = editor.headerScope?.sections { sections() }
            if let reset = editor.reset {
                PitonSection { PitonSettingRow(reset.title, trailing: .action(.danger, run: reset.run)) }
            }
        }
        .onChange(of: editor.rows.map(\.id)) { reordering.listChanged() }
    }

    @ViewBuilder private var add: some View {
        switch editor.add {
        case .none:
            EmptyView()
        case .draft, .pair, .stacked:
            if let draft = EditorDraft(editor.add) { addRow(EditorDraftPage(title: addTitle, draft: draft)) }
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

/// One entry's page: its name as a field when it may be renamed (a pair as two, saved together; else it's only the page's
/// title), its notes, each select's options as a list, its control, its own settings (`details`), its scope, and Remove.
/// Renaming, moving, or removing it goes back to the list: it's another entry then, or none.
struct EditorEntryPage<Scope: View>: View {
    let row: EditorRow<Scope>
    @State private var text = ""
    /// The other half of a pair.
    @State private var second = ""
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        PitonPage(row.text) {
            if hasPanel {
                PitonSection(footer: row.description) {
                    fields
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
            if case .pair(let saved, _, _, let change) = row.name {
                PitonSection {
                    PitonSettingRow("Save", trailing: .action(.accent) { submit(saved, change) })
                        .disabled(text == row.text && second == saved)
                }
            }
            SelectSections(selects: row.leading)
            switch row.trailing {
            case .none: EmptyView()
            case .selects(let selects, _): SelectSections(selects: selects)
            case .control(let control, _):
                PitonSection {
                    control
                        .environment(\.settingControlPlace, .page)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .settingRowFrame()
                }
            }
            if let details = row.details { details }
            if let sections = row.scope?.sections { sections() }
            PitonSection {
                PitonSettingRow(
                    row.end.title,
                    trailing: .action(row.end == .remove ? .danger : .accent) {
                        row.remove()
                        dismiss()
                    })
            }
        }
        .onChange(of: row.text, initial: true) { _, new in text = new }
        .onChange(of: row.second, initial: true) { _, new in second = new }
    }

    /// Whether the entry has anything to edit or note.
    private var hasPanel: Bool {
        switch row.name {
        case .field, .pair: true
        case .fixed, .badge: !row.notes.isEmpty
        }
    }

    @ViewBuilder private var fields: some View {
        switch row.name {
        case .field(let rename):
            name(rename)
        case .pair(let saved, let placeholder, _, let change):
            PitonTextField("", text: $text, mono: true)
                .onSubmit { submit(saved, change) }
                .settingRowFrame()
            PitonTextField(placeholder, text: $second, mono: true)
                .onSubmit { submit(saved, change) }
                .settingRowFrame()
        case .fixed, .badge:
            EmptyView()
        }
    }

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

    /// Both halves of a pair, together.
    private func submit(_ saved: String, _ change: @escaping (String, String) async -> Bool) {
        guard text != row.text || second != saved else { return }
        let typed = (text, second)
        Task {
            if await change(typed.0, typed.1) { dismiss() } else { (text, second) = (row.text, saved) }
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

/// A new entry's page: its fields and its selects' options, saved together with Add; going back drops it.
private struct EditorDraftPage: View {
    let title: String
    let draft: EditorDraft
    @State private var texts: [String]
    @State private var started = false
    @Environment(\.dismiss) private var dismiss

    init(title: String, draft: EditorDraft) {
        self.title = title
        self.draft = draft
        _texts = State(initialValue: draft.placeholders.map { _ in "" })
    }

    var body: some View {
        PitonPage(title) {
            PitonSection {
                EditorDraftFields(
                    placeholders: draft.placeholders, texts: $texts, stacked: draft.stacked, save: save
                )
                .settingRowFrame()
            }
            SelectSections(selects: draft.leading + draft.selects)
            PitonSection {
                PitonSettingRow("Add", trailing: .action(.accent, run: save))
                    .disabled(!draft.isComplete(texts))
            }
        }
        // Clears what a draft left before put in the selects, once per draft, as it opens: the page also disappears and comes back with its tab, which keeps the draft.
        .onAppear {
            if !started { draft.cancel() }
            started = true
        }
    }

    private func save() {
        guard draft.isComplete(texts) else { return }
        draft.commit(EditorDraftFields.trimmed(texts))
        dismiss()
    }
}
