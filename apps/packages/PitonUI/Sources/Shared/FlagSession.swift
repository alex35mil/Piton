import PitonKit
import SwiftUI

/// Asks what a session or chat is flagged with, in the window's dialog (`ActionHandler.flag`): one of the kinds when
/// there's more than Piton's own (↑ and ↓ in the field go through them), and a one-line note, which may be empty. The
/// field has the focus, so ↩ flags. An existing flag is there to edit, or to clear. It stays open until the host took the
/// flag, so a note that's refused (too long, no connection) isn't lost.
struct FlagSessionDialog: View {
    /// What's flagged, by name: the dialog may be about a row that isn't on screen.
    let name: String
    let current: SessionFlag?
    let kinds: [SessionFlagKind]
    let close: () -> Void
    let save: @MainActor (_ kind: String, _ note: String) async throws -> Void
    let clear: () -> Void
    @State private var kind: String
    @State private var note: String
    @State private var saving = false
    /// Why the host didn't take the flag.
    @State private var failure: String?
    @Environment(\.theme) private var theme

    /// `kind`: the one a kind's own shortcut chose; without it, the flag it has, else Flagged.
    init(
        name: String, current: SessionFlag?, kinds: [SessionFlagKind], kind: String?, close: @escaping () -> Void,
        save: @escaping @MainActor (_ kind: String, _ note: String) async throws -> Void, clear: @escaping () -> Void
    ) {
        self.name = name
        self.current = current
        self.kinds = kinds
        self.close = close
        self.save = save
        self.clear = clear
        _kind = State(initialValue: Self.chosen(kind, current: current, kinds: kinds))
        _note = State(initialValue: current?.note ?? "")
    }

    /// The kind it opens on: `asked`, or Flagged when that one is gone.
    static func chosen(_ asked: String?, current: SessionFlag?, kinds: [SessionFlagKind]) -> String {
        let wanted = asked ?? current?.kind ?? SessionFlagKind.flagged
        return kinds.contains { $0.key == wanted } ? wanted : SessionFlagKind.flagged
    }

    var body: some View {
        PitonDialog(
            title: current == nil ? "Flag" : "Edit Flag", message: name, actions: actions, focus: .content,
            content: VStack(alignment: .leading, spacing: theme.space.m) {
                if kinds.count > 1 {
                    PitonFilterChips(
                        selection: $kind,
                        chips: kinds.map { kind in
                            .init(
                                value: kind.key, title: kind.name,
                                symbol: .init(name: FlagSymbol.name, color: theme.color(kind.color.token)))
                        }, wraps: true)
                }
                PitonTextField("Note, if you want one", text: $note, focusOnAppear: true)
                    .onSubmit(submit)
                    .onKeyPress(.downArrow) { step(1) }
                    .onKeyPress(.upArrow) { step(-1) }
                if let failure { PitonBanner(failure, role: .danger, style: .row) }
            },
            cancel: close)
    }

    private var actions: [DialogAction] {
        let submit = DialogAction(
            title: current == nil ? "Flag" : "Save", primary: true, disabled: saving, run: submit)
        return current == nil ? [submit] : [DialogAction(title: "Clear Flag", role: .quiet, run: clear), submit]
    }

    private func submit() {
        guard !saving else { return }
        saving = true
        failure = nil
        Task {
            defer { saving = false }
            do {
                try await save(kind, note)
                close()
            } catch {
                failure = String(describing: error)
            }
        }
    }

    /// The next or previous kind, stopping at the ends.
    private func step(_ offset: Int) -> KeyPress.Result {
        guard kinds.count > 1, let index = kinds.firstIndex(where: { $0.key == kind }) else { return .ignored }
        kind = kinds[min(max(index + offset, 0), kinds.count - 1)].key
        return .handled
    }
}

/// A flag's symbol, in its color.
struct FlagSymbol: View {
    static let name = "flag.fill"
    let flag: SessionFlag
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: Self.name)
            .foregroundStyle(theme.color(flag.color.token))
            .accessibilityLabel(flag.name)
    }
}

/// A flagged session's or chat's line in a list: its symbol and what it says, cut with an ellipsis after `lines`. The
/// tooltip has it whole.
struct FlagLine: View {
    let flag: SessionFlag
    let lines: Int
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.space.xs + 2) {
            FlagSymbol(flag: flag)
            Text(flag.text)
                .lineLimit(lines)
                .multilineTextAlignment(.leading)
        }
        .font(typography.content(.caption))
        .foregroundStyle(theme.secondary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .pitonTooltip(flag.text, tap: .containerTaps)
        .accessibilityElement(children: .combine)
    }
}

/// The open session's flag, over its prompt box, with its whole note: clicked, it's edited; its × clears it. Nothing on
/// a session without one.
struct FlagStrip: View {
    let store: Store
    let session: SessionKey
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme

    var body: some View {
        if let entry = store.entry(session), let flag = entry.flag {
            HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                Button {
                    actions.flag(entry)
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                        FlagSymbol(flag: flag)
                        Text(flag.text)
                            .foregroundStyle(theme.text)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint("Edits the flag")
                Button("Clear Flag", systemImage: "xmark") { actions.clearFlag(entry.key) }
                    .labelStyle(.iconOnly)
                    .buttonStyle(PitonButton(.bare, role: .quiet))
                    .pitonTooltip("Clear Flag", tap: .containerTaps)
            }
            .focusable(false)
            .font(theme.typography.content(.footnote))
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            // Opaque: the conversation scrolls under it, as under the prompt box.
            .pitonShape(.m, fill: theme.surface(.raised), border: theme.hairline)
        }
    }
}
