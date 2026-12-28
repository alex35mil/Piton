import PitonKit
import SwiftUI

/// What a session or chat is flagged with, as the flag panel asks it (`ActionHandler.flag`): the note being typed, a row
/// per kind of flag and one that clears the flag it has, and the keys. The field keeps the focus: ↑ and ↓ choose a row, ↩
/// takes it with the note, ⌘1 to ⌘9 take a kind at once, as a click does, ⌘⌫ clears, and ⇧↩ adds a line. It stays open
/// until the host took the flag, so a note that's refused (too long, no connection) isn't lost.
@MainActor @Observable
final class FlagPanelModel: OverlayKeys {
    enum Row: Hashable {
        case flag(SessionFlagKind)
        case clear
    }

    /// Its id in the window's modals: it takes keys only while it's the topmost.
    let modal = UUID()
    /// What's flagged, by name: it may be a row that isn't on screen.
    let name: String
    let current: SessionFlag?
    let rows: [Row]
    var note: String
    /// Whether the note's field has the focus.
    var focused = true
    private(set) var selected: Int
    private(set) var saving = false
    /// Why the host didn't take the flag.
    private(set) var failure: String?
    @ObservationIgnored private let save: @MainActor (_ kind: String, _ note: String) async throws -> Void
    @ObservationIgnored private let clear: @MainActor () -> Void
    @ObservationIgnored let close: @MainActor () -> Void

    /// `kind`: the one its own shortcut chose; without it, the flag it has, else the first.
    init(
        name: String, current: SessionFlag?, kinds: [SessionFlagKind], kind: String?,
        save: @escaping @MainActor (_ kind: String, _ note: String) async throws -> Void,
        clear: @escaping @MainActor () -> Void, close: @escaping @MainActor () -> Void
    ) {
        self.name = name
        self.current = current
        rows = kinds.map(Row.flag) + (current == nil ? [] : [.clear])
        note = current?.note ?? ""
        let index = { (key: String?) in kinds.firstIndex { $0.key == key } }
        selected = index(kind) ?? index(current?.key) ?? 0
        self.save = save
        self.clear = clear
        self.close = close
    }

    /// The key that takes a row at once.
    static func chord(_ row: Row, at index: Int) -> KeyChord? {
        let digits: [Key] = [.digit1, .digit2, .digit3, .digit4, .digit5, .digit6, .digit7, .digit8, .digit9]
        return switch row {
        case .flag: digits.indices.contains(index) ? KeyChord(digits[index], [.command]) : nil
        case .clear: KeyChord(.delete, [.command])
        }
    }

    /// What ↩ does.
    var action: String {
        switch rows.indices.contains(selected) ? rows[selected] : nil {
        case .clear: "Clear"
        case .flag, nil: current == nil ? "Flag" : "Save"
        }
    }

    func takeSelected() {
        if rows.indices.contains(selected) { take(rows[selected]) }
    }

    func take(_ row: Row) {
        guard !saving else { return }
        switch row {
        case .clear:
            close()
            clear()
        case .flag(let kind):
            selected = rows.firstIndex(of: row) ?? selected
            saving = true
            failure = nil
            Task {
                defer { saving = false }
                do {
                    try await save(kind.key, note)
                    close()
                } catch {
                    failure = String(describing: error)
                }
            }
        }
    }

    /// The arrows go through the rows and the note's lines under them as one column.
    private func moves(down: Bool) -> Bool {
        down
            ? selected < rows.count - 1 || TextEditing.caretLeaves(note, down: true)
            : TextEditing.caretLeaves(note, down: false)
    }

    var chords: [KeyChord] {
        // Only what it takes now: on iOS a registered key never reaches the field, whatever `press` says.
        (moves(down: true) ? [KeyChord(.down)] : []) + (moves(down: false) ? [KeyChord(.up)] : [])
            + [KeyChord(.return), KeyChord(.return, [.shift])]
            + rows.enumerated().compactMap { Self.chord($1, at: $0) }
    }

    func press(_ chord: KeyChord) -> Bool {
        switch chord {
        case KeyChord(.down):
            guard moves(down: true) else { return false }
            selected = min(selected + 1, rows.count - 1)
        case KeyChord(.up):
            guard moves(down: false) else { return false }
            selected = max(selected - 1, 0)
        case KeyChord(.return): takeSelected()
        case KeyChord(.return, [.shift]): TextEditing.insertNewline()
        default:
            guard let index = rows.indices.first(where: { Self.chord(rows[$0], at: $0) == chord }) else { return false }
            take(rows[index])
        }
        return true
    }
}

/// The flag panel over the window: the flags, the note under them, and what ↩ does. The field isn't on top, where a
/// picker's search is: what's typed is the note and filters nothing. A tap or a click on a flag takes it.
struct FlagPanel: View {
    @Bindable var model: FlagPanelModel
    @Environment(\.theme) private var theme

    /// On the iPhone there are no keys to show.
    private var showsKeys: Bool {
        switch PanelPresentation.current {
        case .floating: true
        case .sheet: false
        }
    }

    var body: some View {
        PitonOverlay(close: model.close) {
            VStack(alignment: .leading, spacing: 0) {
                ScrollViewReader { proxy in
                    FittedScroll(min: 0, max: theme.length("overlay.width") * 0.6, indicators: false) {
                        VStack(spacing: 0) {
                            ForEach(Array(model.rows.enumerated()), id: \.element) { row($1, at: $0) }
                        }
                        .padding(.top, theme.length("row.inset"))
                    }
                    .onChange(of: model.selected) { showSelected(proxy) }
                    // As it opens too, on a flag that may be further down: once the list has its height.
                    .onGeometryChange(for: CGFloat.self) {
                        $0.size.height
                    } action: { _ in
                        showSelected(proxy)
                    }
                }
                VStack(alignment: .leading, spacing: theme.space.s) {
                    PitonTextField(
                        "Note, if you want one", text: $model.note, axis: .vertical, lines: 1...6,
                        focus: $model.focused
                    )
                    .onSubmit(model.takeSelected)
                    if let failure = model.failure { PitonBanner(failure, role: .danger, style: .row) }
                }
                .padding(theme.space.m)
                PitonDivider(weight: .separator).padding(.horizontal, theme.length("row.inset"))
                footer
            }
        }
        .modalDismissal(isPresented: true, id: model.modal, close: model.close)
    }

    private func showSelected(_ proxy: ScrollViewProxy) {
        if model.rows.indices.contains(model.selected) { proxy.scrollTo(model.rows[model.selected]) }
    }

    private func row(_ row: FlagPanelModel.Row, at index: Int) -> some View {
        Button {
            model.take(row)
        } label: {
            Group {
                switch row {
                case .flag(let kind):
                    PitonRow(kind.name, symbol: .system(FlagSymbol.name), selected: index == model.selected) {
                        if kind.key == model.current?.key {
                            Text("Now").font(theme.typography.content(.caption)).foregroundStyle(theme.dim)
                        }
                        keycap(row, at: index)
                    }
                    .symbolColor(theme.color(kind.color.token))
                case .clear:
                    PitonRow("Clear Flag", symbol: .clearFlag, selected: index == model.selected) {
                        keycap(row, at: index)
                    }
                    .symbolColor(theme.secondary)
                }
            }
        }
        .buttonStyle(.plain)
        .focusable(false)
        .accessibilityAddTraits(index == model.selected ? .isSelected : [])
    }

    @ViewBuilder private func keycap(_ row: FlagPanelModel.Row, at index: Int) -> some View {
        if showsKeys, let chord = FlagPanelModel.chord(row, at: index) { PitonKeycap(chord) }
    }

    private var footer: some View {
        HStack(spacing: theme.space.m) {
            Text(model.name)
                .font(theme.typography.content(.footnote))
                .foregroundStyle(theme.dim)
                .lineLimit(1)
            Spacer(minLength: theme.space.m)
            if showsKeys {
                HStack(spacing: theme.space.xs) {
                    Text("New Line").font(theme.typography.content(.footnote)).foregroundStyle(theme.dim)
                    PitonKeycap(KeyChord(.return, [.shift]))
                }
            }
            Button(action: model.takeSelected) {
                HStack(spacing: theme.space.xs) {
                    Text(model.action)
                    if showsKeys { PitonKeycap(KeyChord(.return)) }
                }
            }
            .buttonStyle(PitonButton(.ghost, size: .s))
            .disabled(model.saving)
            .focusable(false)
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }
}

/// A flag's symbol, in its color; one whose kind is gone is an outline in gray.
struct FlagSymbol: View {
    static let name = "flag.fill"
    let flag: SessionFlag
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: flag.kind == nil ? "flag" : Self.name)
            .foregroundStyle(flag.kind.map { theme.color($0.color.token) } ?? theme.secondary)
            .accessibilityLabel(flag.name)
    }
}

/// A flag as a badge in its color, by its short name in a list and its full one elsewhere; one whose kind is gone is only
/// its symbol.
struct FlagBadge: View {
    enum Form {
        case short, full
    }

    let flag: SessionFlag
    let form: Form
    @Environment(\.theme) private var theme

    var body: some View {
        if let kind = flag.kind {
            PitonBadge(
                text(kind), systemImage: FlagSymbol.name, color: theme.color(kind.color.token)
            )
            .accessibilityLabel(kind.name)
        } else {
            FlagSymbol(flag: flag).font(theme.typography.data(.caption))
        }
    }

    private func text(_ kind: SessionFlagKind) -> String {
        switch form {
        case .short: kind.label
        case .full: kind.name
        }
    }
}

/// A flag on one line of a list: its badge, then its note's first line, cut at its end; the badge alone where only a
/// letter or two of the note would fit. The tooltip has all of it.
struct FlagLine: View {
    let flag: SessionFlag
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        ViewThatFits(in: .horizontal) {
            if flag.summary != nil {
                HStack(spacing: theme.space.s) {
                    FlagBadge(flag: flag, form: .short).fixedSize()
                    FlagSummary(flag: flag)
                        .frame(
                            minWidth: 0, idealWidth: typography.points(.caption) * 3, maxWidth: .infinity,
                            alignment: .leading)
                }
            }
            FlagBadge(flag: flag, form: .short)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .pitonTooltip(flag.text, tap: .containerTaps)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(flag.text)
    }
}

/// A flag's note's first line, in a list.
struct FlagSummary: View {
    let flag: SessionFlag
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        if let summary = flag.summary {
            Text(summary)
                .font(typography.content(.caption))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
                .truncationMode(.tail)
        }
    }
}

/// A flag's note as it's edited over the prompt box, and its keys while its field has the focus: ↩ saves, ⇧↩ adds a line,
/// Esc drops the change. Leaving the field saves too, once: an edit that ended (saved, dropped, moved to the panel, its
/// flag cleared) sends nothing more. A note the host refused stays in the field.
@MainActor @Observable
final class FlagNoteEdit: OverlayKeys {
    let session: SessionKey
    let flag: SessionFlag
    var note: String
    var focused = true
    private(set) var phase = Phase.editing(failure: nil)
    /// Whether its field is on screen: only then does a refused note take the focus back.
    @ObservationIgnored private var hasField = true
    @ObservationIgnored private let save: @MainActor (_ note: String) async throws -> Void
    @ObservationIgnored private let close: @MainActor () -> Void

    enum Phase: Equatable {
        /// `failure`: why the host didn't take the note, when it was asked to.
        case editing(failure: String?)
        case saving
        case ended
    }

    init(
        session: SessionKey, flag: SessionFlag, save: @escaping @MainActor (_ note: String) async throws -> Void,
        close: @escaping @MainActor () -> Void
    ) {
        self.session = session
        self.flag = flag
        note = flag.note ?? ""
        self.save = save
        self.close = close
    }

    let chords = [KeyChord(.return), KeyChord(.return, [.shift]), KeyChord(.escape)]

    func press(_ chord: KeyChord) -> Bool {
        switch chord {
        case KeyChord(.return): submit()
        case KeyChord(.return, [.shift]): TextEditing.insertNewline()
        case KeyChord(.escape): end()
        default: return false
        }
        return true
    }

    /// Ends the edit without saving it.
    func end() {
        phase = .ended
        close()
    }

    func submit() {
        switch phase {
        case .saving, .ended: return
        case .editing: break
        }
        guard note != flag.note ?? "" else { return end() }
        // What's typed next is for the prompt box: the field only stays until the list has the note.
        let typing = focused
        focused = false
        phase = .saving
        let sent = note
        Task {
            do {
                try await save(sent)
                if phase == .saving { end() }
            } catch {
                guard phase == .saving else { return }
                phase = .editing(failure: String(describing: error))
                if typing, hasField { focused = true }
            }
        }
    }

    func fieldShown() { hasField = true }

    /// Its field is gone: another screen is shown (the note is saved, unless the host refused it: it waits for the user to
    /// come back), or the flag was cleared, on any device (nothing is left to save).
    func fieldGone(flagged: Bool) {
        hasField = false
        focused = false
        guard flagged else { return end() }
        if phase == .editing(failure: nil) { submit() }
    }
}

/// The open session's flag, over its prompt box: its full name and its whole note, which scrolls once it's long. A click on
/// the flag opens the panel; on the note, edits it in place (`FlagNoteEdit`); × clears the flag. Nothing on a session
/// without one.
struct FlagStrip: View {
    let store: Store
    let session: SessionKey
    /// How tall a line of the note is, measured: what's beside it is centered on the first one.
    @State private var line: CGFloat = 0
    /// How tall the whole note is, as text or as its field: kept over both, so nothing moves as one becomes the other.
    @State private var height: CGFloat = 0
    @Environment(ActionHandler.self) private var actions
    @Environment(\.inModal) private var inModal
    @Environment(\.theme) private var theme

    private var edit: FlagNoteEdit? { actions.editingNote.flatMap { $0.session == session ? $0 : nil } }

    var body: some View {
        if let entry = store.entry(session), let flag = entry.flag {
            VStack(alignment: .leading, spacing: theme.space.s) {
                HStack(alignment: .firstLineCenter, spacing: theme.space.s) {
                    Button {
                        actions.flag(entry)
                    } label: {
                        FlagBadge(flag: flag, form: .full).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .focusable(false)
                    .pitonTooltip("Change Flag", tap: .containerTaps)
                    .accessibilityHint("Changes the flag")
                    note(entry, flag)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Clear Flag", systemImage: "xmark") { actions.clearFlag(entry.key) }
                        .labelStyle(.iconOnly)
                        .buttonStyle(PitonButton(.bare, role: .quiet))
                        .focusable(false)
                        .pitonTooltip("Clear Flag", tap: .containerTaps)
                }
                if case .editing(let failure?) = edit?.phase { PitonBanner(failure, role: .danger, style: .row) }
            }
            .background {
                Text(verbatim: " ").hidden().onGeometryChange(for: CGFloat.self) {
                    $0.size.height
                } action: {
                    line = $0
                }
            }
            .font(theme.typography.content(.footnote))
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            // Opaque: the conversation scrolls under it, as under the prompt box.
            .pitonShape(
                .m, fill: theme.surface(.raised),
                border: edit?.focused == true ? theme.color("field.focused.border.color") : theme.hairline)
        }
    }

    /// The most lines that show at once: the rest scrolls, in the field too.
    private static let lines = 6

    @ViewBuilder private func note(_ entry: SessionEntry, _ flag: SessionFlag) -> some View {
        if let edit {
            @Bindable var edit = edit
            PitonTextField(
                "Note", text: $edit.note, axis: .vertical, lines: 1...Self.lines, focus: $edit.focused,
                inPlace: .footnote
            )
            .onSubmit(edit.submit)
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                height = $0
            }
            .alignmentGuide(.firstLineCenter) { _ in line / 2 }
            // Nothing typed while it's saved would be: the field only shows the note until the list has it.
            .allowsHitTesting(edit.phase != .saving)
            .onChange(of: edit.focused) { _, now in
                if now { actions.focus(.prompt, in: inModal) } else { edit.submit() }
            }
            .onAppear { edit.fieldShown() }
            .onDisappear { edit.fieldGone(flagged: store.entry(edit.session)?.flag != nil) }
            .id(ObjectIdentifier(edit))
        } else {
            Button {
                actions.editNote(of: entry)
            } label: {
                ScrollView {
                    Text(flag.note ?? "Add Note")
                        .italic(flag.note == nil)
                        .foregroundStyle(flag.note == nil ? theme.dim : theme.text)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.height
                        } action: {
                            height = $0
                        }
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(height: min(height, line * CGFloat(Self.lines)))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusable(false)
            .alignmentGuide(.firstLineCenter) { _ in line / 2 }
            .accessibilityHint("Edits the note")
        }
    }
}

extension VerticalAlignment {
    private enum FirstLineCenter: AlignmentID {
        static func defaultValue(in context: ViewDimensions) -> CGFloat { context[VerticalAlignment.center] }
    }

    /// The middle of a text's first line, for what stands beside it; a view that says nothing, its own middle.
    fileprivate static let firstLineCenter = VerticalAlignment(FirstLineCenter.self)
}

/// Clear Flag's symbol: a flag's outline, dashed, on the system symbol's proportions.
struct ClearFlagMark: View {
    let size: CGFloat

    var body: some View {
        Outline()
            .stroke(
                .foreground,
                style: StrokeStyle(lineWidth: size / 11, lineCap: .round, lineJoin: .round, dash: [size / 7, size / 6])
            )
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }

    private struct Outline: Shape {
        func path(in rect: CGRect) -> Path {
            let at = { (x: CGFloat, y: CGFloat) in
                CGPoint(x: rect.minX + rect.width * x / 12, y: rect.minY + rect.height * y / 12)
            }
            return Path { path in
                path.move(to: at(2, 11.4))
                path.addLine(to: at(2, 1.4))
                path.addCurve(to: at(6.6, 1.7), control1: at(4, 0.6), control2: at(5.4, 1.2))
                path.addCurve(to: at(10.6, 1.9), control1: at(7.8, 2.2), control2: at(9.4, 2.4))
                path.addLine(to: at(10.6, 7))
                path.addCurve(to: at(6.6, 6.9), control1: at(9.4, 7.6), control2: at(7.8, 7.4))
                path.addCurve(to: at(2, 7), control1: at(5.4, 6.4), control2: at(4, 6.2))
            }
        }
    }
}
