import PitonKit
import SwiftUI

/// One action in Settings › Keyboard: its title (with a kind note, and notes for shadowing and taken defaults), and at
/// the trailing edge one line per shortcut, `[+] [field] [row action]`, the + on the last line only. An action with no
/// shortcut has one empty field. A conflict the action's binding wins is a note under the row, with Swap and Replace.
/// The row only shows the model's states (`KeymapShortcuts`) and reports intents to its page.
struct KeyboardRow: View {
    let action: AppAction
    let shortcuts: KeymapShortcuts
    /// The page's recording state, to show the field being recorded.
    let recording: KeyboardSettings.Recording?
    /// ⌥ is held: a changed default's ↺ is × instead.
    let alternate: Bool
    let problem: String?
    let intent: (KeyboardSettings.Intent) -> Void
    /// The last field's frame in the window, beside the visible +: the bubble for a new shortcut points at it.
    @State private var addFrame: CGRect = .zero
    @Environment(\.theme) private var theme

    var body: some View {
        let list = shortcuts.shortcuts(for: action)
        VStack(alignment: .leading, spacing: theme.space.s) {
            // The title centered on the first shortcut's line; more lines and notes go down from there.
            HStack(alignment: .keyboardFirstLine, spacing: theme.space.m) {
                label(list)
                Spacer(minLength: theme.space.s)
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
            ForEach(keptConflicts(list), id: \.self) { conflict in
                conflictNote(conflict, list)
            }
            if let problem {
                PitonBanner(problem, role: .danger)
            }
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }

    // MARK: Label

    private func label(_ list: [KeymapShortcut]) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            // A size under a setting's title: the page is a long list of short names.
            Text(action.title)
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(theme.text)
                .alignmentGuide(.keyboardFirstLine) { $0[VerticalAlignment.center] }
            ForEach(notes(list), id: \.self) { note in
                Text(note)
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.dim)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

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
    static func describe(_ shadow: KeymapShadow, for action: AppAction) -> String {
        let keys = KeyEquivalents.display(shadow.inner.sequence)
        if shadow.inner.action == action {
            return "Outside \(shadow.inner.context.title), \(keys) runs \(shadow.outer.action.title)"
        }
        return "In \(shadow.inner.context.title), \(keys) runs \(shadow.inner.action.title) instead"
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
        .alignmentGuide(.keyboardFirstLine) { $0[VerticalAlignment.center] }
    }

    private func addButton(visible: Bool) -> some View {
        Button {
            intent(.record(action, .add(action.context), anchor: addFrame))
        } label: {
            // In the same box as the row action, so the gaps on both sides of the field match.
            RowActionIcon(symbol: "plus")
        }
        .buttonStyle(.plain)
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
        // While recording, the field keeps what it has: the bubble holds what's typed until it's saved.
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
                "Also \(other.action.title)'s"
                    + (other.context == shortcut.context ? "" : " (\(other.context.title))")
                    + (wins ? ": this one wins" : ": that one wins"))
        }
        if let issue = shortcut.issues.first { return .issue(KeyboardSettings.describe(issue)) }
        if let shadow = shortcuts.shadows(of: action, shortcut.sequence, at: shortcut.context).first {
            return .note(Self.describe(shadow, for: action))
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
                case .delete: ("xmark", "Delete")
                case .reset(let sequence):
                    (
                        "arrow.counterclockwise",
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
            .buttonStyle(.plain)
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
            SwipeAction(title: "Delete", systemImage: "xmark") { intent(.delete(action, shortcut)) }
        case .untouched, .added, .turnedOff:
            nil
        }
    }

    static let actionWidth: CGFloat = 26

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
        let whereText = other.context == conflict.kept.context ? "here" : "in \(other.context.title)"
        let text: String =
            switch conflict.kind {
            case .sameContext: "\(keys) is also \(other.action.title)'s \(whereText); this one wins"
            case .prefix:
                "\(keys) and \(KeyEquivalents.display(other.sequence)) (\(other.action.title)) start the same way; "
                    + "\(other.action.title)'s isn't bound"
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

/// A shortcut's row action as a neutral icon: the secondary color, brighter with a fill under the pointer.
private struct RowActionIcon: View {
    let symbol: String
    @State private var hovered = false
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: theme.typography.points(.settings(.detail)), weight: .medium))
            .foregroundStyle(hovered ? theme.text : theme.dim)
            .frame(width: KeyboardRow.actionWidth, height: KeyboardRow.actionWidth)
            .background(PitonShape(.s, in: theme).fill(hovered ? theme.color("row.hover.background") : .clear))
            .contentShape(Rectangle())
            #if os(macOS)
                .onHover { hovered = $0 }
            #endif
    }
}

extension VerticalAlignment {
    /// A Keyboard row's first line: the title's middle meets the first shortcut field's.
    private enum KeyboardFirstLine: AlignmentID {
        static func defaultValue(in context: ViewDimensions) -> CGFloat { context[VerticalAlignment.center] }
    }

    fileprivate static let keyboardFirstLine = VerticalAlignment(KeyboardFirstLine.self)
}
