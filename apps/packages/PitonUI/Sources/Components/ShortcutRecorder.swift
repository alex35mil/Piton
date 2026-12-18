import PitonKit
import SwiftUI

/// What the keys recorded so far would do, as the recorder's owner judges them.
enum ShortcutVerdict: Equatable {
    /// Nothing typed yet.
    case waiting
    /// Fine to save, with an optional plain note (another action has the key outside this context).
    case ready(note: String?)
    /// Not bound as typed: why.
    case refused(String)
    /// Other actions have it here: the question, and whether Swap is offered.
    case conflict(String, swap: Bool)
}

/// A bubble that records a shortcut, as Raycast's. Above its field (below when there's no room), centered, with an arrow
/// pointing at it, in one outline. Its stage shows the keys typed as large caps; before any, it cycles through
/// examples that teach the rules ("Press ⌘ K / for a single key": a combination, a sequence, ⌫). One line under the
/// keys says what they'd do when that's worth saying. The footer has the context over the action on the left, then the
/// toggle that records ↩, Esc, ⌘W, and ⌫ as keys (`ellipsis.rectangle`, at any point in a sequence), and what the keys
/// do now: Close Esc, Save ↩, or Swap ⌘↩ and Replace ⌥↩. ⌫ takes back the last key. Its controls show a fill under
/// the pointer. The keys themselves are its
/// owner's (`ShortcutRecorder` in PitonKit); the bubble shows the state and reports clicks.
struct PitonShortcutRecorder: View {
    /// The action it records for, and the context it applies in: the footer's left.
    let title: String
    let context: String
    let chords: [KeyChord]
    let verdict: ShortcutVerdict
    /// ↩, Esc, ⌘W, and ⌫ are recorded as keys: the buttons save and cancel.
    @Binding var literal: Bool
    let save: () -> Void
    let swap: () -> Void
    let replace: () -> Void
    let cancel: () -> Void
    @Environment(\.theme) private var theme
    /// Where its field's middle is, from its leading edge: the arrow points there.
    @Environment(\.windowMenuAnchorX) private var anchorX
    @Environment(\.windowMenuSide) private var side
    /// The footer's natural width: the bubble widens to it when its actions need more than `width`.
    @State private var footerWidth: CGFloat = 0
    /// The message's natural width, with its margins: a long refusal widens the bubble rather than being cut.
    @State private var messageWidth: CGFloat = 0

    /// Its width, unless the footer needs more (then as wide as the footer).
    static let width: CGFloat = 360
    static let arrow = CGSize(width: 20, height: 9)

    var body: some View {
        let shapeWidth = max(Self.width, footerWidth, messageWidth)
        let x = min(max(anchorX ?? shapeWidth / 2, 24), shapeWidth - 24)
        let shape = BubbleShape(corner: theme.corner(.l), arrow: Self.arrow, arrowX: x, side: side)
        return VStack(spacing: 0) {
            // The keys centered in the stage; what they'd do sits over its lower edge, so it never moves the keys or
            // changes the bubble's height. Its width, like the footer's, widens the bubble when it needs more.
            stage
                .frame(maxWidth: .infinity)
                .frame(height: 150)
                .overlay(alignment: .bottom) {
                    message.padding(.bottom, theme.space.m)
                }
                .background {
                    message
                        .fixedSize()
                        .hidden()
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.width
                        } action: {
                            messageWidth = $0
                        }
                }
                .onChange(of: verdict) { _, verdict in
                    // No message: nothing of its width to keep.
                    switch verdict {
                    case .waiting, .ready(note: nil): messageWidth = 0
                    case .ready(note: .some), .refused, .conflict: break
                    }
                }
            // Short of both edges, as a widget's lines between rows.
            PitonDivider(weight: .separator)
                .padding(.horizontal, theme.space.m)
            footer
                .padding(.horizontal, theme.space.m)
                .frame(height: 50)
                .background {
                    // The footer's natural width, measured apart from the bubble's.
                    footer
                        .padding(.horizontal, theme.space.m)
                        .fixedSize()
                        .hidden()
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.width
                        } action: {
                            footerWidth = $0
                        }
                }
        }
        // In the corner, outside the stage the examples redraw: its tooltip stays while they change.
        .overlay(alignment: .topTrailing) {
            RecorderLiteralToggle(literal: $literal)
                .padding(theme.space.s)
                .padding(.top, side == .below ? Self.arrow.height : 0)
        }
        .frame(width: max(Self.width, footerWidth, messageWidth))
        .padding(side == .above ? .bottom : .top, Self.arrow.height)
        .background(shape.fill(theme.color("menu.background")))
        .overlay(shape.stroke(theme.color("menu.border.color"), lineWidth: 1))
        .compositingGroup()
        .shadow(color: .black.opacity(0.35), radius: 16, y: 6)
    }

    // MARK: Stage

    @ViewBuilder private var stage: some View {
        if chords.isEmpty {
            RecorderHints(literal: literal)
        } else {
            RecorderSequence(chords: chords)
        }
    }

    /// What the keys would do, when that's worth saying: a centered chip in its role's tint (a refusal's danger, a
    /// conflict's warning; a shadowing note quiet), in the theme's shape as the connection's status chip.
    @ViewBuilder private var message: some View {
        let line: (String, Role)? =
            switch verdict {
            case .waiting: nil
            case .ready(let note): note.map { ($0, .quiet) }
            case .refused(let reason): (reason, .danger)
            case .conflict(let question, _): (question, .warning)
            }
        if let (text, role) = line {
            HStack(spacing: theme.space.s) {
                Image(systemName: role.symbol)
                Text(text)
                    .lineLimit(1)
            }
            .font(theme.typography.content(.settings(.detail)))
            .foregroundStyle(role.colors(theme).fg)
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            .pitonShape(.l, fill: role.tint(theme), border: role.tint(theme))
            .padding(.horizontal, theme.space.l)
        }
    }

    // MARK: Footer

    /// Where the shortcut applies over the action it's for, then Cancel and what the keys do now.
    private var footer: some View {
        HStack(spacing: theme.space.m) {
            VStack(alignment: .leading, spacing: 1) {
                Text(context)
                    .font(theme.typography.content(.settings(.caption)))
                    .foregroundStyle(theme.dim)
                    .lineLimit(1)
                Text(title)
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.text)
                    .lineLimit(1)
            }
            .fixedSize()
            Spacer(minLength: theme.space.m)
            // Everything on one line at its own width: when it needs more than the bubble's width, the bubble widens.
            HStack(spacing: theme.space.xs) { actions }
                .fixedSize()
        }
    }

    /// Cancel first, always; then what the keys would do: Save, or Swap and Replace. While ↩ and Esc are recorded,
    /// they're buttons without keys.
    @ViewBuilder private var actions: some View {
        RecorderAction(title: "Cancel", key: hint("Esc"), run: cancel)
        switch verdict {
        case .conflict(_, let swapOffered):
            if swapOffered {
                RecorderAction(title: "Swap", key: hint("⌘↩"), run: swap)
            }
            RecorderAction(title: "Replace", key: hint("⌥↩"), run: replace)
        case .ready:
            RecorderAction(title: "Save", key: hint("↩"), run: save)
        case .waiting, .refused:
            EmptyView()
        }
    }

    /// An action's key, unless ↩ and Esc are being recorded (then nothing but a click runs it).
    private func hint(_ key: String) -> String? {
        literal ? nil : key
    }
}

/// The examples the stage cycles through before any key is typed, each a sentence around its keys: "Press ⌘ K / for a
/// single key". With ↩ and Esc recorded, one that says so.
private struct RecorderHints: View {
    let literal: Bool
    @State private var index = 0
    @Environment(\.theme) private var theme

    private struct Hint {
        let lead: String
        let chords: [KeyChord]
        let meaning: String
    }

    private var hints: [Hint] {
        if literal {
            return [
                Hint(lead: "Press", chords: [KeyChord(.return), KeyChord(.escape)], meaning: "to record them as keys")
            ]
        }
        return [
            Hint(lead: "Press", chords: [KeyChord(.k, [.command])], meaning: "for a single key"),
            Hint(lead: "Press", chords: [KeyChord(.n, [.shift, .command])], meaning: "for a combination"),
            Hint(
                lead: "Press", chords: [KeyChord(.w, [.option]), KeyChord(.w)],
                meaning: "for a sequence, up to \(ShortcutRecorder.maxChords) keys"),
            Hint(lead: "Press", chords: [KeyChord(.delete)], meaning: "to take back the last key"),
        ]
    }

    var body: some View {
        let hint = hints[index % hints.count]
        VStack(spacing: theme.space.m) {
            Text(hint.lead)
                .font(theme.typography.content(.settings(.text)))
                .foregroundStyle(theme.dim)
            RecorderSequence(chords: hint.chords, faint: true)
            Text(hint.meaning)
                .font(theme.typography.content(.settings(.text)))
                .foregroundStyle(theme.dim)
        }
        .id(index)
        .transition(.opacity)
        .task(id: literal) {
            index = 0
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                withAnimation(.easeInOut(duration: 0.3)) { index += 1 }
            }
        }
    }
}

/// A sequence's chords on the stage, a wide gap between chords so they read apart from the keys inside each.
private struct RecorderSequence: View {
    let chords: [KeyChord]
    var faint = false
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.m) {
            ForEach(Array(chords.enumerated()), id: \.offset) { index, chord in
                if index > 0 {
                    // Then: a dim arrow between a sequence's steps.
                    Image(systemName: "arrow.right")
                        .font(.system(size: faint ? 11 : 13, weight: .semibold))
                        .foregroundStyle(theme.dim.opacity(0.7))
                }
                RecorderKeycaps(chord: chord, faint: faint)
            }
        }
    }
}

/// A chord as large square caps, each symbol centered: the stage's.
private struct RecorderKeycaps: View {
    let chord: KeyChord
    var faint = false
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.xs) {
            ForEach(Array(PitonKeycap.caps(chord).enumerated()), id: \.offset) { _, cap in
                // The keycap's look (the `keycap.*` tokens: a see-through fill, no outline), in a size for the stage;
                // an example is smaller.
                Text(cap)
                    .font(.system(size: faint ? 15 : 20, weight: .medium))
                    .foregroundStyle(theme.color("keycap.text.color"))
                    .frame(minWidth: faint ? 30 : 40, minHeight: faint ? 30 : 40)
                    .padding(.horizontal, cap.count > 1 ? theme.space.s : 0)
                    .pitonShape(
                        .s, fill: theme.color("keycap.background"), border: theme.color("keycap.border.color")
                    )
            }
        }
    }
}

/// An action in the footer: its words, then its key in a small keycap ("Close Esc").
private struct RecorderAction: View {
    let title: String
    /// Its key as words in a keycap ("Esc", "⌘↩").
    let key: String?
    let run: () -> Void
    @Environment(\.theme) private var theme

    @State private var hovered = false

    var body: some View {
        Button(action: run) {
            HStack(spacing: theme.space.s) {
                Text(title)
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(hovered ? theme.text : theme.secondary)
                    .lineLimit(1)
                if let key {
                    Text(key)
                        .font(theme.typography.data(.caption))
                        .foregroundStyle(theme.color("keycap.text.color"))
                        .padding(.horizontal, theme.length("keycap.padding.horizontal") + 2)
                        .padding(.vertical, 1)
                        .pitonShape(
                            .s, fill: theme.color("keycap.background"),
                            border: theme.color("keycap.border.color"))
                }
            }
            .fixedSize()
            .padding(.horizontal, theme.space.s)
            .padding(.vertical, 4)
            // A clickable control shows a fill under the pointer, as a row does.
            .background(
                PitonShape(.s, in: theme).fill(hovered ? theme.color("row.hover.background") : .clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        #if os(macOS)
            .onHover { hovered = $0 }
        #endif
    }
}

/// The footer's toggle for recording ↩, Esc, ⌘W, and ⌫ as keys: an icon, filled while on, with a hover fill.
private struct RecorderLiteralToggle: View {
    @Binding var literal: Bool
    @State private var hovered = false
    @Environment(\.theme) private var theme

    var body: some View {
        Button {
            literal.toggle()
        } label: {
            Image(systemName: literal ? "ellipsis.rectangle.fill" : "ellipsis.rectangle")
                .font(.system(size: theme.typography.points(.settings(.text))))
                .foregroundStyle(literal ? theme.accent.fg : hovered ? theme.text : theme.secondary)
                .frame(width: 28, height: 26)
                .background(
                    PitonShape(.s, in: theme).fill(hovered ? theme.color("row.hover.background") : .clear)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        #if os(macOS)
            .onHover { hovered = $0 }
        #endif
        .pitonTooltip(
            literal
                ? "↩, Esc, ⌘W, and ⌫ are recorded as keys. Click to use them to save, close, and take back again."
                : "Record ↩, Esc, ⌘W, and ⌫ as keys",
            tap: .containerTaps
        )
        .accessibilityLabel("Record ↩ and Esc as keys")
        .accessibilityAddTraits(literal ? .isSelected : [])
    }
}

/// A rounded rectangle with an arrow at `arrowX` pointing at what it's about (down from its bottom when it's above it,
/// up from its top when it's below), as one outline: a stroke runs around the arrow, never across its base.
private struct BubbleShape: Shape {
    let corner: CGFloat
    let arrow: CGSize
    let arrowX: CGFloat
    let side: WindowMenu.Side

    func path(in rect: CGRect) -> Path {
        let top = side == .below ? rect.minY + arrow.height : rect.minY
        let bottom = side == .above ? rect.maxY - arrow.height : rect.maxY
        let (left, right) = (rect.minX, rect.maxX)
        let r = min(corner, (bottom - top) / 2, (right - left) / 2)
        let x = rect.minX + arrowX
        let half = arrow.width / 2
        var path = Path()
        path.move(to: CGPoint(x: left + r, y: top))
        if side == .below {
            path.addLine(to: CGPoint(x: x - half, y: top))
            path.addLine(to: CGPoint(x: x, y: rect.minY))
            path.addLine(to: CGPoint(x: x + half, y: top))
        }
        path.addLine(to: CGPoint(x: right - r, y: top))
        path.addArc(tangent1End: CGPoint(x: right, y: top), tangent2End: CGPoint(x: right, y: top + r), radius: r)
        path.addLine(to: CGPoint(x: right, y: bottom - r))
        path.addArc(tangent1End: CGPoint(x: right, y: bottom), tangent2End: CGPoint(x: right - r, y: bottom), radius: r)
        if side == .above {
            path.addLine(to: CGPoint(x: x + half, y: bottom))
            path.addLine(to: CGPoint(x: x, y: rect.maxY))
            path.addLine(to: CGPoint(x: x - half, y: bottom))
        }
        path.addLine(to: CGPoint(x: left + r, y: bottom))
        path.addArc(tangent1End: CGPoint(x: left, y: bottom), tangent2End: CGPoint(x: left, y: bottom - r), radius: r)
        path.addLine(to: CGPoint(x: left, y: top + r))
        path.addArc(tangent1End: CGPoint(x: left, y: top), tangent2End: CGPoint(x: left + r, y: top), radius: r)
        path.closeSubpath()
        return path
    }
}
