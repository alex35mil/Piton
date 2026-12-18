import PitonKit
import SwiftUI

/// What a shortcut field shows.
enum ShortcutFieldContent: Equatable {
    /// A shortcut: its keys as keycaps.
    case keys(KeySequence)
    /// Recording into it: what it has until the recording is saved (its keys, or nothing), with the focus ring. What's
    /// typed is the recorder's, not the field's.
    case recording(KeySequence?)
    /// No shortcut: an empty field to record one ("Record Shortcut").
    case empty
}

/// What's said about a field's shortcut, beside its keys.
enum ShortcutFieldMark: Equatable {
    case none
    /// Something wrong with it on its own (not bound as written, or taking over a standard command): a warning symbol
    /// with the text in its tooltip.
    case issue(String)
    /// Another action's binding conflicts with it: the field's outline in the warning role, the text in its tooltip.
    case conflict(String)
    /// Plain detail (shadowing): the neutral info mark, the text in its tooltip.
    case note(String)
}

/// A shortcut as a field you click and type into, like System Settings' recorder: the keys as keycaps, the field's
/// focus ring while it records, and its mark. The recording itself (taking the keys, the pause that ends a sequence) is
/// its owner's: the field shows the state and reports clicks. Settings › Keyboard is made of these.
struct PitonShortcutField: View {
    let content: ShortcutFieldContent
    /// The context, when it's narrower than the action's.
    var detail: String?
    var mark: ShortcutFieldMark = .none
    /// A click: with the field's frame in the window, where a recorder opens.
    let record: (CGRect) -> Void
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme

    var body: some View {
        Button {
            record(frame)
        } label: {
            HStack(spacing: theme.space.s) {
                keys
                Spacer(minLength: 0)
                if let detail {
                    Text(detail)
                        .font(theme.typography.data(.caption))
                        .foregroundStyle(theme.secondary)
                        .lineLimit(1)
                }
                switch mark {
                case .issue where !recording, .note where !recording:
                    // Neutral: a note to read in its tooltip (a standard command's key taken over, the key running
                    // another action outside this context), not an alarm.
                    Image(systemName: "info.app").foregroundStyle(theme.dim)
                case .none, .conflict, .note, .issue:
                    EmptyView()
                }
            }
            // One height whatever it shows: keycaps are taller than the empty field's text.
            .frame(width: Self.width, height: Self.contentHeight, alignment: .leading)
            .fieldSurface(focused: recording)
            .overlay {
                if case .conflict = mark, !recording {
                    PitonShape(.s, in: theme).stroke(theme.warning.fg, lineWidth: 1)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
        }
        .pitonTooltip(tooltip, tap: .containerTaps)
        .accessibilityHint("Records a new shortcut")
    }

    /// Wide enough for a sequence of two chords and its context.
    static let width: CGFloat = 170
    /// The tallest it shows: a row of keycaps.
    static let contentHeight: CGFloat = 22

    private var tooltip: String? {
        if recording { return nil }
        switch mark {
        case .none: return nil
        case .issue(let text), .conflict(let text), .note(let text): return text
        }
    }

    private var recording: Bool {
        if case .recording = content { true } else { false }
    }

    @ViewBuilder private var keys: some View {
        switch content {
        case .keys(let sequence):
            PitonKeycap(sequence)
        case .recording(let sequence?):
            PitonKeycap(sequence)
        case .recording(nil), .empty:
            Text("Record Shortcut").font(theme.typography.content(.settings(.detail))).foregroundStyle(theme.dim)
        }
    }
}
