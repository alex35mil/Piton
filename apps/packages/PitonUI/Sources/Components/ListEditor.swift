import SwiftUI

/// One row of a list editor: its text (a path, a name), an optional description and notes under it, what's set on it
/// after it (`EditorRowTrailing`), a remove button, and an optional scope. `muted` dims it: a row that isn't in
/// effect.
struct EditorRow<Scope: View>: Identifiable {
    let id: String
    let text: String
    var description: String?
    var notes: [SettingNote] = []
    var muted = false
    var name: EditorRowName = .fixed
    var trailing: EditorRowTrailing = .none
    /// Sections of the entry's own settings, on its page only: at a regular width they're elsewhere on the list's page.
    var details: AnyView?
    var scope: SettingRowScope<Scope>?
    let remove: () -> Void

    /// What a compact row shows after the text: the pair's other half, or what's set on it.
    var shownValue: String? {
        switch name {
        case .pair(let second, _): second
        case .fixed, .badge, .field: trailing.value
        }
    }
}

/// What an editor row sets besides its text: on the row, or on the entry's page at a compact width, where the row shows
/// `value`. (`SettingTrailing` is one setting's: it has no row of several selects, and most of it, a row that navigates or
/// a choice, isn't an entry's.)
enum EditorRowTrailing {
    /// Nothing: the entry is its text.
    case none
    /// Selects: a map's value, an item's options.
    case selects([SettingSelect], value: String? = nil)
    /// One control of another kind (a profile's models), which takes the page's width there.
    case control(AnyView, value: String)

    /// What a compact row shows after the text.
    var value: String? {
        switch self {
        case .none: nil
        case .selects(_, let value): value
        case .control(_, let value): value
        }
    }
}

/// How an editor row shows its text, and whether it's edited. An edit is submitted with Return and says whether it took
/// effect (false: refused, or nothing to change), so the field goes back to the row's text.
enum EditorRowName {
    /// Text that isn't edited.
    case fixed
    /// A fixed name, as a badge: a choice from a list (a preset, as the Environment widget shows it).
    case badge
    /// A field: the text edited in place (a map's key, a text item).
    case field(rename: (String) async -> Bool)
    /// Two fields, the row's text and `second`, changed together.
    case pair(second: String, change: (_ first: String, _ second: String) async -> Bool)
}

/// What Add does: append a draft row to fill in, or open a menu of what can be added.
enum EditorAdd {
    /// A new row at the end: a text field with `placeholder` and the draft's own selects (a map's value),
    /// nothing saved until it's committed (Return, or its Add button); Esc or Cancel drops it. `cancel` clears what the
    /// draft's selects hold.
    case draft(placeholder: String, selects: [SettingSelect] = [], commit: (String) -> Void, cancel: () -> Void)
    /// A new row of two fields, saved once both have text.
    case pair(first: String, second: String, commit: (_ first: String, _ second: String) -> Void)
    /// A menu of entries (a searchable one when it's long), anchored to the Add button; a page of them on a compact one.
    case menu([MenuEntry])
    /// Nothing left to add.
    case none
}

/// A list edited in a settings section: a header row (the setting's title and description, Add at the row's trailing
/// end, where its scope would be), then its entries on a panel of their own under it, each with its own remove button
/// and, when entries keep their own file, its own scope. The header and the panel are separate subviews, so they sit
/// in a `PitonSection` (or under its Advanced fold) like any other row. A map editor is this with a value control per
/// row (`PitonMapEditor`). On a compact page, it's one row, which opens a page of its entries
/// (`ListEditorPage`).
struct PitonListEditor<Scope: View, HeaderScope: View>: View {
    let title: String
    var description: String?
    var notes: [SettingNote] = []
    let rows: [EditorRow<Scope>]
    let add: EditorAdd
    /// The setting's own scope, when entries don't have one each (a list the files replace whole). It goes before Add.
    var headerScope: SettingRowScope<HeaderScope>?
    /// The whole list's reset, when the setting is one value: on its page only.
    var reset: SettingReset?
    /// Whether the entries have a scope column.
    var scoped: Bool
    /// Saves the entries' ids in a new order, in a list whose order matters: each entry then has a handle to drag it by.
    /// Whether it took.
    var reorder: (([String]) async -> Bool)?
    @State private var reordering = RowReorder()
    @State private var drafting = false
    @State private var addFrame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions
    @Environment(\.settingRowLayout) private var layout

    var body: some View {
        switch layout {
        case .regular: regular
        case .compact:
            PitonSettingRow(
                title, notes: notes,
                trailing: .page(nil) { AnyView(ListEditorPage(editor: self)) })
        }
    }

    private var regular: some View {
        // One subview, the header and its entries' panel together: a section draws its hairlines between subviews, and
        // none belongs between a setting and its own entries.
        VStack(spacing: 0) {
            PitonSettingRow(
                title, description: description, notes: notes, trailing: .control(headerTrailing),
                scope: SettingRowScope(icon: { addButton }))
            entries
        }
        .onChange(of: rows.map(\.id)) { reordering.listChanged() }
    }

    @ViewBuilder private var entries: some View {
        if !rows.isEmpty || drafting {
            let shown = reordering.shown(rows)
            let order = shown.map(\.id)
            VStack(spacing: 0) {
                ForEach(Array(shown.enumerated()), id: \.element.id) { index, row in
                    // Rows of different heights slide over the hairlines' places while one is dragged.
                    if index > 0 { divider.opacity(reordering.isDragging ? 0 : 1) }
                    EditorRowView(
                        row: row, scoped: scoped,
                        handle: reorder.map { save in
                            RowReorderHandle(
                                reorder: reordering, id: row.id, title: row.text, order: order, save: save)
                        }
                    )
                    .reordered(row.id, in: order, by: reordering)
                }
                if drafting, let draft = EditorDraft(add) {
                    if !rows.isEmpty { divider }
                    DraftRow(
                        scoped: scoped,
                        draft: EditorDraft(
                            placeholders: draft.placeholders, selects: draft.selects,
                            commit: { texts in
                                drafting = false
                                draft.commit(texts)
                            },
                            cancel: {
                                drafting = false
                                draft.cancel()
                            }))
                }
            }
            .nestedPanel()
        }
    }

    private var divider: some View {
        PitonDivider(weight: .separator).padding(.horizontal, theme.space.m)
    }

    @ViewBuilder private var headerTrailing: some View {
        if let headerScope { headerScope.icon() }
    }

    @ViewBuilder private var addButton: some View {
        switch add {
        case .none:
            Color.clear
        case .draft, .pair:
            PitonRowAction(title: "Add", systemImage: PitonRowAction.addSymbol) { drafting = true }
                .disabled(drafting)
        case .menu(let entries):
            PitonRowAction(title: "Add", systemImage: PitonRowAction.addSymbol) {
                actions.menu = Self.menu(entries, title: title, anchor: addFrame) { actions.menu = nil }
            }
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                addFrame = $0
            }
        }
    }

    /// Add's menu of what the list doesn't have yet, beside the control at `anchor`.
    static func menu(
        _ entries: [MenuEntry], title: String, anchor: CGRect, close: @escaping () -> Void
    ) -> WindowMenu {
        let list = PitonMenuList(
            entries: entries, title: "Add \(title)", search: .whenLong, width: .fitting(min: 260, max: 420),
            close: close)
        return WindowMenu(anchor: anchor, placement: .roomier, content: AnyView(list))
    }
}

extension PitonListEditor where HeaderScope == EmptyView {
    /// A list whose entries each keep their own scope (or none has one).
    init(
        _ title: String, description: String? = nil, notes: [SettingNote] = [], rows: [EditorRow<Scope>],
        add: EditorAdd, scoped: Bool
    ) {
        self.init(
            title: title, description: description, notes: notes, rows: rows, add: add, headerScope: nil,
            scoped: scoped)
    }
}

extension View {
    /// A panel inside a settings row's section: one surface step up from where it sits, inset from the section's
    /// sides, so the rows on it read as the contents of the row above.
    fileprivate func nestedPanel() -> some View {
        modifier(NestedPanel())
    }
}

private struct NestedPanel: ViewModifier {
    @Environment(\.theme) private var theme
    @Environment(\.surfaceLevel) private var level

    func body(content: Content) -> some View {
        content
            .environment(\.surfaceLevel, level.next)
            // No outline: it reads by its fill, as a section's panel does (`pitonShape` draws the hairline without one).
            .pitonShape(.m, fill: theme.surface(level.next), border: theme.surface(level.next))
            .padding(.horizontal, theme.space.m)
            .padding(.bottom, theme.space.m)
    }
}

/// A scope column's content: the scope, or the column's room when there's none.
private struct ScopeSlot<Scope: View>: View {
    let scope: SettingRowScope<Scope>?

    var body: some View {
        if let scope { scope.icon() } else { Color.clear }
    }
}

/// An entry row: its text (editable in place when it may be renamed), its selects, remove, and its scope.
private struct EditorRowView<Scope: View>: View {
    let row: EditorRow<Scope>
    let scoped: Bool
    let handle: RowReorderHandle?
    @State private var text = ""
    /// The other half of a pair.
    @State private var second = ""
    @Environment(\.theme) private var theme

    var body: some View {
        // The name with its description and notes under it; its selects, Remove, and the scope centered on them, as
        // every settings row has them.
        line
            .settingRowFrame()
            .opacity(row.muted ? 0.55 : 1)
            .onChange(of: row.text, initial: true) { _, new in text = new }
            .onChange(of: row.shownValue, initial: true) { _, new in second = new ?? "" }
    }

    private var line: some View {
        HStack(alignment: .center, spacing: theme.space.m) {
            handle
            VStack(alignment: .leading, spacing: 2) {
                switch row.name {
                case .field(let rename):
                    PitonTextField("", text: $text, mono: true)
                        .onSubmit {
                            guard text != row.text else { return }
                            let typed = text
                            Task {
                                // Refused or unchanged: show what the file has, not what was typed.
                                if await !rename(typed) { text = row.text }
                            }
                        }
                case .pair(let saved, let change):
                    HStack(spacing: theme.space.s) {
                        PitonTextField("", text: $text, mono: true)
                        PitonTextField("", text: $second, mono: true)
                    }
                    .onSubmit {
                        guard text != row.text || second != saved else { return }
                        let typed = (text, second)
                        Task {
                            if await !change(typed.0, typed.1) { (text, second) = (row.text, saved) }
                        }
                    }
                case .fixed:
                    Text(row.text)
                        .font(theme.typography.data(.settings(.text)))
                        .foregroundStyle(theme.text)
                        .textSelection(.enabled)
                case .badge:
                    PitonBadge(row.text, lettering: .verbatim, size: .settings(.text))
                }
                if let description = row.description {
                    SettingNoteView(note: .note(description, nil))
                }
                ForEach(row.notes, id: \.self) { SettingNoteView(note: $0) }
            }
            Spacer(minLength: theme.space.s)
            switch row.trailing {
            case .none: EmptyView()
            case .selects(let selects, _):
                ForEach(Array(selects.enumerated()), id: \.offset) { SettingSelectMenu(select: $1) }
            case .control(let control, _): control
            }
            // Remove and the scope together, as a draft's Cancel and Confirm are, so their columns line up.
            HStack(spacing: theme.space.xs) {
                PitonRowAction(
                    title: "Remove \(row.text)", systemImage: PitonRowAction.removeSymbol, action: row.remove)
                if scoped {
                    ScopeSlot(scope: row.scope)
                        .frame(width: PitonSettingRow<EmptyView, EmptyView>.scopeWidth)
                }
            }
        }
    }
}

/// A new entry as its fields are filled in: one per placeholder (a pair has two), and the draft's own selects, saved as a
/// whole once every field has text.
struct EditorDraft {
    let placeholders: [String]
    let selects: [SettingSelect]
    /// Takes one trimmed, nonempty text per placeholder.
    let commit: ([String]) -> Void
    let cancel: () -> Void

    init(
        placeholders: [String], selects: [SettingSelect], commit: @escaping ([String]) -> Void,
        cancel: @escaping () -> Void
    ) {
        self.placeholders = placeholders
        self.selects = selects
        self.commit = commit
        self.cancel = cancel
    }

    /// What Add drafts; nil when it opens a menu, or there's nothing to add.
    init?(_ add: EditorAdd) {
        switch add {
        case .draft(let placeholder, let selects, let commit, let cancel):
            self.init(placeholders: [placeholder], selects: selects, commit: { commit($0[0]) }, cancel: cancel)
        case .pair(let first, let second, let commit):
            self.init(placeholders: [first, second], selects: [], commit: { commit($0[0], $0[1]) }, cancel: {})
        case .menu, .none: return nil
        }
    }
}

/// A draft's fields, the first with focus. Return moves to the first empty field, or saves when none is.
struct EditorDraftFields: View {
    let placeholders: [String]
    @Binding var texts: [String]
    let save: () -> Void
    @FocusState private var focused: Int?

    var body: some View {
        ForEach(Array(placeholders.enumerated()), id: \.offset) { index, placeholder in
            PitonTextField(
                placeholder,
                text: Binding(
                    get: { texts.indices.contains(index) ? texts[index] : "" },
                    set: { if texts.indices.contains(index) { texts[index] = $0 } }),
                mono: true, focusOnAppear: index == 0
            )
            .focused($focused, equals: index)
            .onSubmit {
                // Every field empty: `save` drops the draft.
                if Self.isBlank(texts) || Self.isComplete(texts) {
                    save()
                } else {
                    focused = Self.trimmed(texts).firstIndex(of: "")
                }
            }
        }
    }

    static func trimmed(_ texts: [String]) -> [String] {
        texts.map { $0.trimmingCharacters(in: .whitespaces) }
    }

    static func isBlank(_ texts: [String]) -> Bool { trimmed(texts).allSatisfy(\.isEmpty) }

    static func isComplete(_ texts: [String]) -> Bool { !trimmed(texts).contains("") }
}

/// The row Add appends: the draft's fields and selects, saved as a whole: Return or ✓ commits it once every field has
/// text, Esc or × drops it.
private struct DraftRow: View {
    let scoped: Bool
    let draft: EditorDraft
    @State private var texts: [String]
    @Environment(\.theme) private var theme

    init(scoped: Bool, draft: EditorDraft) {
        self.scoped = scoped
        self.draft = draft
        _texts = State(initialValue: draft.placeholders.map { _ in "" })
    }

    var body: some View {
        HStack(spacing: theme.space.m) {
            HStack(spacing: theme.space.s) {
                EditorDraftFields(placeholders: draft.placeholders, texts: $texts, save: save)
            }
            .onKeyPress(.escape) {
                draft.cancel()
                return .handled
            }
            ForEach(Array(draft.selects.enumerated()), id: \.offset) { SettingSelectMenu(select: $1) }
            // Cancel in the column an entry's Remove takes, Confirm in its scope's: the draft lines up with the entries
            // above it, with no empty column at the end.
            HStack(spacing: theme.space.xs) {
                PitonRowAction(title: "Cancel", systemImage: PitonRowAction.removeSymbol, action: draft.cancel)
                PitonRowAction(title: "Add", systemImage: PitonRowAction.confirmSymbol, action: save)
                    .disabled(!EditorDraftFields.isComplete(texts))
                    .frame(width: scoped ? PitonSettingRow<EmptyView, EmptyView>.scopeWidth : nil)
            }
        }
        .settingRowFrame()
    }

    private func save() {
        if EditorDraftFields.isComplete(texts) {
            draft.commit(EditorDraftFields.trimmed(texts))
        } else if EditorDraftFields.isBlank(texts) {
            draft.cancel()
        }
    }
}
