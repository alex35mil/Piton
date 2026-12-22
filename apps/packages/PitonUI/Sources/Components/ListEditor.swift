import SwiftUI

/// One row of a list editor: its text (a path, a name), an optional description and notes under it, controls after it
/// (a map's value select, an item's options), a remove button, and an optional scope. `muted` dims it: a row that isn't
/// in effect.
struct EditorRow<Controls: View, Scope: View>: Identifiable {
    let id: String
    let text: String
    var description: String?
    var notes: [SettingNote] = []
    var muted = false
    /// How the text shows: a field to edit in place (a map's key, a text item), or a fixed name as a badge (a preset, as
    /// the Environment widget shows it).
    var name: EditorRowName = .field
    @ViewBuilder var controls: () -> Controls
    var scope: (() -> Scope)?
    /// The edited text, submitted with Return; whether it took effect (false: refused, or nothing to change), so the
    /// field goes back to the row's text. Nil: the text isn't renamed.
    var rename: ((String) async -> Bool)?
    let remove: () -> Void
}

/// How an editor row shows its text.
enum EditorRowName {
    /// A field: the text edited in place, renamed on Return.
    case field
    /// A fixed name, as a badge: a choice from a list (a preset).
    case badge
}

/// What Add does: append a draft row to fill in, or open a menu of what can be added.
enum EditorAdd<DraftControls: View> {
    /// A new row at the end: a text field with `placeholder` and the draft's own controls (a map's value select),
    /// nothing saved until it's committed (Return, or its Add button); Esc or Cancel drops it.
    case draft(placeholder: String, controls: () -> DraftControls, commit: (String) -> Void, cancel: () -> Void)
    /// A menu of entries (a searchable one when it's long), anchored to the Add button.
    case menu([MenuEntry])
    /// Nothing left to add.
    case none
}

/// A list edited in a settings section: a header row (the setting's title and description, Add at the row's trailing
/// end, where its scope would be), then its entries on a panel of their own under it, each with its own remove button
/// and, when entries keep their own file, its own scope. The header and the panel are separate subviews, so they sit
/// in a `PitonSection` (or under its Advanced fold) like any other row. A map editor is this with a value control per
/// row (`PitonMapEditor`).
struct PitonListEditor<Controls: View, Scope: View, HeaderScope: View, DraftControls: View>: View {
    let title: String
    var description: String?
    var notes: [SettingNote] = []
    let rows: [EditorRow<Controls, Scope>]
    let add: EditorAdd<DraftControls>
    /// The setting's own scope, when entries don't have one each (a list the files replace whole). It goes before Add.
    var headerScope: (() -> HeaderScope)?
    /// Whether the entries have a scope column.
    var scoped: Bool
    @State private var drafting = false
    @State private var addFrame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        // One subview, the header and its entries' panel together: a section draws its hairlines between subviews, and
        // none belongs between a setting and its own entries.
        VStack(spacing: 0) {
            PitonSettingRow(
                title, description: description, notes: notes, trailing: .control(headerTrailing),
                scope: { addButton })
            entries
        }
    }

    @ViewBuilder private var entries: some View {
        if !rows.isEmpty || drafting {
            VStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                    if index > 0 { divider }
                    EditorRowView(row: row, scoped: scoped)
                }
                if drafting, case .draft(let placeholder, let controls, let commit, let cancel) = add {
                    if !rows.isEmpty { divider }
                    DraftRow(
                        placeholder: placeholder, scoped: scoped, controls: controls,
                        commit: { text in
                            drafting = false
                            commit(text)
                        },
                        cancel: {
                            drafting = false
                            cancel()
                        })
                }
            }
            .nestedPanel()
        }
    }

    private var divider: some View {
        PitonDivider(weight: .separator).padding(.horizontal, theme.space.m)
    }

    @ViewBuilder private var headerTrailing: some View {
        if let headerScope { headerScope() }
    }

    @ViewBuilder private var addButton: some View {
        switch add {
        case .none:
            Color.clear
        case .draft:
            PitonRowAction(title: "Add", systemImage: PitonRowAction.addSymbol) { drafting = true }
                .disabled(drafting)
        case .menu(let entries):
            PitonRowAction(title: "Add", systemImage: PitonRowAction.addSymbol) { showMenu(entries) }
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: {
                    addFrame = $0
                }
        }
    }

    private func showMenu(_ entries: [MenuEntry]) {
        let list = PitonMenuList(
            entries: entries, title: "Add \(title)", search: .whenLong, width: .fitting(min: 260, max: 420),
            close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: addFrame, placement: .roomier, content: AnyView(list))
    }
}

extension PitonListEditor where HeaderScope == EmptyView {
    /// A list whose entries each keep their own scope (or none has one).
    init(
        _ title: String, description: String? = nil, notes: [SettingNote] = [], rows: [EditorRow<Controls, Scope>],
        add: EditorAdd<DraftControls>, scoped: Bool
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
    let scope: (() -> Scope)?

    var body: some View {
        if let scope { scope() } else { Color.clear }
    }
}

/// An entry row: its text (editable in place when it may be renamed), the controls, remove, and its scope.
private struct EditorRowView<Controls: View, Scope: View>: View {
    let row: EditorRow<Controls, Scope>
    let scoped: Bool
    @State private var text = ""
    @Environment(\.theme) private var theme

    var body: some View {
        // The name, its controls, Remove, and the scope on one line; the description and notes across the row under
        // them, as every settings row has them.
        VStack(alignment: .leading, spacing: 2) {
            line
            if row.description != nil || !row.notes.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    if let description = row.description {
                        Text(description)
                            .font(theme.typography.content(.settings(.detail)))
                            .foregroundStyle(theme.dim)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    ForEach(row.notes, id: \.self) { SettingNoteView(note: $0) }
                }
            }
        }
        .settingRowFrame()
        .opacity(row.muted ? 0.55 : 1)
        .onAppear { text = row.text }
        .onChange(of: row.text) { _, new in text = new }
    }

    private var line: some View {
        HStack(alignment: .center, spacing: theme.space.m) {
            Group {
                switch (row.name, row.rename) {
                case (.field, .some(let rename)):
                    PitonTextField("", text: $text, mono: true)
                        .onSubmit {
                            guard text != row.text else { return }
                            let typed = text
                            Task {
                                // Refused or unchanged: show what the file has, not what was typed.
                                if await !rename(typed) { text = row.text }
                            }
                        }
                case (.field, nil):
                    Text(row.text)
                        .font(theme.typography.data(.settings(.text)))
                        .foregroundStyle(theme.text)
                        .textSelection(.enabled)
                case (.badge, _):
                    PitonBadge(row.text, lettering: .verbatim, size: .settings(.text))
                }
            }
            Spacer(minLength: theme.space.s)
            row.controls()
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

/// The row Add appends: a field with focus and the draft's controls, saved as a whole: Return or ✓ commits a nonempty
/// text, Esc or × drops it.
private struct DraftRow<Controls: View>: View {
    let placeholder: String
    let scoped: Bool
    let controls: () -> Controls
    let commit: (String) -> Void
    let cancel: () -> Void
    @State private var text = ""
    @Environment(\.theme) private var theme

    private var trimmed: String { text.trimmingCharacters(in: .whitespaces) }

    var body: some View {
        HStack(spacing: theme.space.m) {
            PitonTextField(placeholder, text: $text, mono: true, focusOnAppear: true)
                .onSubmit(save)
                .onKeyPress(.escape) {
                    cancel()
                    return .handled
                }
            controls()
            // Cancel in the column an entry's Remove takes, Confirm in its scope's: the draft lines up with the entries
            // above it, with no empty column at the end.
            HStack(spacing: theme.space.xs) {
                PitonRowAction(title: "Cancel", systemImage: PitonRowAction.removeSymbol, action: cancel)
                PitonRowAction(title: "Add", systemImage: PitonRowAction.confirmSymbol, action: save)
                    .disabled(trimmed.isEmpty)
                    .frame(width: scoped ? PitonSettingRow<EmptyView, EmptyView>.scopeWidth : nil)
            }
        }
        .settingRowFrame()
    }

    private func save() {
        if trimmed.isEmpty { cancel() } else { commit(trimmed) }
    }
}
