import PitonKit
import SwiftUI

/// One action in Settings › Keyboard: its title with its notes under it (a kind note, taken defaults), and centered on
/// them at the trailing edge one line per shortcut, `[+] [field] [row action]`, the + on the last line only. An action
/// with no shortcut has one empty field. Across the row under both: each conflict the action's binding wins, with Swap
/// and Replace.
/// The row only shows the model's states (`KeymapShortcuts`) and reports intents to its page.
///
/// On a compact page, the row shows the shortcuts as text and opens the action's page, which has the fields and the rest.
struct KeyboardRow: View {
    let action: AppAction
    /// The kinds of flags, whose names the actions that flag with one are titled by.
    let flags: [SessionFlagKind]
    let shortcuts: KeymapShortcuts
    /// The page's recording state, to show the field being recorded.
    let recording: KeyboardSettings.Recording?
    /// ⌥ is held: a changed default's ↺ is × instead.
    let alternate: Bool
    let problem: String?
    let intent: (KeyboardSettings.Intent) -> Void
    /// Takes the keys while a field records. The compact row's page draws it: the page under it can't take keys.
    let recorder: () -> AnyView
    /// The last field's frame in the window, beside the visible +: the bubble for a new shortcut points at it.
    @State private var addFrame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(\.settingRowLayout) private var layout
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        let list = shortcuts.shortcuts(for: action)
        switch layout {
        case .regular: regular(list)
        case .compact:
            let keys = list.filter { $0.binding != nil }.map { KeyEquivalents.display($0.sequence) }
            PitonSettingRow(
                action.title(flags), notes: compactNotes(list),
                trailing: .page(keys.isEmpty ? "None" : keys.joined(separator: ", ")) { AnyView(page(list)) })
        }
    }

    /// What a compact row's one line picks from: a refused edit, then a conflict.
    private func compactNotes(_ list: [KeymapShortcut]) -> [SettingNote] {
        if let problem { return [.warning(problem)] }
        let conflicts = list.contains { !shortcuts.conflicts(of: action, $0.sequence, at: $0.context).isEmpty }
        return conflicts ? [.note("Conflicts with another shortcut", .warning)] : []
    }

    /// The action's own page: its shortcuts' fields, notes, and conflicts.
    private func page(_ list: [KeymapShortcut]) -> some View {
        PitonPage(action.title(flags)) {
            PitonSection {
                VStack(alignment: .leading, spacing: theme.space.s) {
                    lines(list)
                    notesView(list)
                    problems(list)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .settingRowFrame()
            }
        }
        // A pushed page doesn't inherit it from the page under it.
        .disabled(!isEnabled)
        .background { recorder() }
    }

    private func regular(_ list: [KeymapShortcut]) -> some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            // The title with its notes under it, and the shortcuts centered on them, as every settings row has its
            // control; what needs an answer (a conflict, a refused edit) across the row under both.
            HStack(alignment: .center, spacing: theme.space.m) {
                VStack(alignment: .leading, spacing: 2) {
                    // A size under a setting's title: the page is a long list of short names.
                    Text(action.title(flags))
                        .font(theme.typography.content(.settings(.detail)))
                        .foregroundStyle(theme.text)
                    notesView(list)
                }
                Spacer(minLength: theme.space.s)
                lines(list)
            }
            problems(list)
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }

    private func lines(_ list: [KeymapShortcut]) -> some View {
        VStack(alignment: .trailing, spacing: theme.space.xs) {
            if list.isEmpty {
                line(nil, last: true)
            } else {
                ForEach(Array(list.enumerated()), id: \.offset) { index, shortcut in
                    line(shortcut, last: index == list.count - 1)
                }
            }
        }
    }

    private func notesView(_ list: [KeymapShortcut]) -> some View {
        ForEach(notes(list), id: \.self) { SettingNoteView(note: .note($0, nil)) }
    }

    /// The conflicts to resolve, and a refused edit.
    @ViewBuilder private func problems(_ list: [KeymapShortcut]) -> some View {
        ForEach(keptConflicts(list), id: \.self) { conflict in
            conflictNote(conflict, list)
        }
        if let problem {
            PitonBanner(problem, role: .danger)
        }
    }

    // MARK: Notes

    /// The row's plain notes: a kind note, what a taken default runs now, and shadowing on either side.
    private func notes(_ list: [KeymapShortcut]) -> [String] {
        var out: [String] = []
        if action.rowKinds.count > 1 {
            for shortcut in list {
                guard let binding = shortcut.binding else { continue }
                let kinds = action.rowKinds.filter { kind in
                    shortcuts.active(at: shortcut.context, kind: kind).contains {
                        $0.sequence == binding.sequence && $0.binding == .action(action)
                    }
                }
                if !kinds.isEmpty, kinds.count < action.rowKinds.count {
                    out.append(
                        "\(KeyEquivalents.display(shortcut.sequence)): "
                            + kinds.map(\.title).joined(separator: ", ") + " only")
                }
            }
        }
        for shortcut in list {
            let keys = KeyEquivalents.display(shortcut.sequence)
            switch shortcut.state {
            case .turnedOff:
                if let other = shortcuts.takenBy(action, shortcut.sequence, at: shortcut.context) {
                    out.append("\(keys) now runs \(other.title)")
                }
            // Shadowing is the field's info mark and its tooltip, not a line under the title.
            case .untouched, .added, .changed:
                break
            }
        }
        return out
    }

    /// Shadowing in plain words, from `action`'s side.
    static func describe(_ shadow: KeymapShadow, for action: AppAction, flags: [SessionFlagKind]) -> String {
        let place = shadow.inner.context.title
        let runs = { (at: KeymapPlace) in "\(KeyEquivalents.display(at.sequence)) runs \(at.action.title(flags))" }
        if shadow.inner.action == action { return "Outside \(place), \(runs(shadow.outer))" }
        return "In \(place), \(runs(shadow.inner)) instead"
    }

    // MARK: Lines

    @ViewBuilder private func line(_ shortcut: KeymapShortcut?, last: Bool) -> some View {
        HStack(spacing: theme.space.s) {
            addButton(visible: last)
            field(shortcut)
                // A new shortcut's bubble points at the last field, the one + sits beside.
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: { frame in
                    if last { addFrame = frame }
                }
            rowAction(shortcut)
        }
    }

    private func addButton(visible: Bool) -> some View {
        Button {
            intent(.record(action, .add(action.context), anchor: addFrame))
        } label: {
            // In the same box as the row action, so the gaps on both sides of the field match.
            RowActionIcon(symbol: PitonRowAction.addSymbol)
        }
        .buttonStyle(PitonButton(.bare, role: .quiet))
        .pitonTooltip("Add Shortcut", tap: .containerTaps)
        .pitonContextMenu(addEntries)
        .opacity(visible ? 1 : 0)
        .disabled(!visible)
        .accessibilityLabel("Add Shortcut")
    }

    /// + with a right-click: add in a context inside the action's.
    private var addEntries: [MenuEntry] {
        KeymapContext.allCases.filter { $0.isWithin(action.context) && $0 != action.context }.map { context in
            MenuEntry(id: context.rawValue, title: "Add in \(context.title)") {
                intent(.record(action, .add(context), anchor: addFrame))
            }
        }
    }

    @ViewBuilder private func field(_ shortcut: KeymapShortcut?) -> some View {
        let target: KeyboardSettings.Recording.Target =
            shortcut.map { .replace($0) } ?? .add(action.context)
        let active = recording.map { $0.action == action && $0.target == target } ?? false
        // While recording, the field keeps what it has: the bubble holds what's typed until it closes.
        let current = shortcut.flatMap { $0.binding == nil ? nil : $0.sequence }
        let content: ShortcutFieldContent =
            if active {
                .recording(current)
            } else if let shortcut, shortcut.binding != nil {
                .keys(shortcut.sequence)
            } else {
                .empty
            }
        PitonShortcutField(
            content: content,
            detail: shortcut.flatMap { $0.context == action.context ? nil : $0.context.title },
            mark: shortcut.map(mark) ?? .none,
            record: { intent(.record(action, target, anchor: $0)) })
    }

    private func mark(_ shortcut: KeymapShortcut) -> ShortcutFieldMark {
        let conflicts = shortcuts.conflicts(of: action, shortcut.sequence, at: shortcut.context)
        if let conflict = conflicts.first {
            let other = conflict.kept.action == action ? conflict.other : conflict.kept
            let wins = conflict.kept.action == action
            return .conflict(
                "Also \(other.action.title(flags))'s"
                    + (wins ? ": this one wins" : ": that one wins"))
        }
        if let issue = shortcut.issues.first { return .issue(KeyboardSettings.describe(issue)) }
        if let shadow = shortcuts.shadows(of: action, shortcut.sequence, at: shortcut.context).first {
            return .note(Self.describe(shadow, for: action, flags: flags))
        }
        return .none
    }

    @ViewBuilder private func rowAction(_ shortcut: KeymapShortcut?) -> some View {
        if let shortcut {
            let rowAction = shortcut.rowAction(alternate: alternate)
            // A changed default's Reset says how to delete it instead: ⌥ on the Mac, a swipe on touch.
            #if os(macOS)
                let deleteInstead = "hold ⌥ to delete"
            #else
                let deleteInstead = "swipe to delete"
            #endif
            let changed: Bool =
                switch shortcut.state {
                case .changed: true
                case .untouched, .added, .turnedOff: false
                }
            let (symbol, title): (String, String) =
                switch rowAction {
                case .delete: (PitonRowAction.removeSymbol, "Delete")
                case .reset(let sequence):
                    (
                        PitonRowAction.resetSymbol,
                        "Reset to default: \(KeyEquivalents.display(sequence))" + (changed ? "; \(deleteInstead)" : "")
                    )
                }
            Button {
                switch rowAction {
                case .delete: intent(.delete(action, shortcut))
                case .reset: intent(.reset(action, shortcut))
                }
            } label: {
                RowActionIcon(symbol: symbol)
            }
            .buttonStyle(PitonButton(.bare, role: .quiet))
            .pitonTooltip(title, tap: .containerTaps)
            .accessibilityLabel(title)
            .pitonSwipeAction(swipe(shortcut))
        } else {
            Color.clear.frame(width: Self.actionWidth, height: 24)
        }
    }

    /// On touch, a changed default's Delete is a swipe (its button is Reset).
    private func swipe(_ shortcut: KeymapShortcut) -> SwipeAction? {
        switch shortcut.state {
        case .changed:
            SwipeAction(title: "Delete", systemImage: PitonRowAction.removeSymbol) { intent(.delete(action, shortcut)) }
        case .untouched, .added, .turnedOff:
            nil
        }
    }

    static let actionWidth: CGFloat = PitonRowAction.size

    // MARK: Conflicts

    /// The conflicts this action's bindings win: their note goes here.
    private func keptConflicts(_ list: [KeymapShortcut]) -> [KeymapConflict] {
        var out: [KeymapConflict] = []
        for shortcut in list {
            for conflict in shortcuts.conflicts(of: action, shortcut.sequence, at: shortcut.context)
            where conflict.kept.action == action && !out.contains(conflict) {
                out.append(conflict)
            }
        }
        return out
    }

    private func conflictNote(_ conflict: KeymapConflict, _ list: [KeymapShortcut]) -> some View {
        let keys = KeyEquivalents.display(conflict.kept.sequence)
        let other = conflict.other
        let title = other.action.title(flags)
        let text: String =
            switch conflict.kind {
            case .sameContext: "\(keys) is also \(title)'s here; this one wins"
            case .prefix:
                "\(keys) and \(KeyEquivalents.display(other.sequence)) (\(title)) start the same way; "
                    + "\(title)'s isn't bound"
            }
        // Swap when the kept shortcut is a changed default: the other action gets that default.
        let replaced: KeySequence? = list.first {
            $0.sequence == conflict.kept.sequence && $0.context == conflict.kept.context
        }
        .flatMap { shortcut in
            switch shortcut.state {
            case .changed(let replacing): replacing
            case .untouched, .added, .turnedOff: nil
            }
        }
        return HStack(spacing: theme.space.s) {
            Image(systemName: Role.warning.symbol)
            Text(text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let replaced {
                Button("Swap") { intent(.swap(conflict, replaced)) }
                    .buttonStyle(PitonButton(.outline, role: .warning, size: .s))
            }
            Button("Replace") { intent(.replace(conflict)) }
                .buttonStyle(PitonButton(.outline, role: .warning, size: .s))
        }
        .font(theme.typography.content(.settings(.detail)))
        .foregroundStyle(theme.warning.fg)
        .padding(.horizontal, theme.space.s)
        .padding(.vertical, theme.space.xs)
        .pitonShape(.s, fill: Role.warning.tint(theme))
    }
}
