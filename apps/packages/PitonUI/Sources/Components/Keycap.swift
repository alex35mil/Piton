import PitonKit
import SwiftUI

/// A shortcut's keys as keycaps: each chord a cap (`⌘` `K`), a sequence's chords one after another. Uses the keymap's
/// display names, so on the Mac a key shows what the current layout types there.
struct PitonKeycap: View {
    let sequence: KeySequence
    @Environment(\.theme) private var theme
    /// On an overlay (a picker, a menu, the palette), which is lighter, a keycap takes its overlay tokens.
    @Environment(\.surfaceLevel) private var level

    init(_ sequence: KeySequence) {
        self.sequence = sequence
    }

    init(_ chord: KeyChord) {
        sequence = KeySequence(chord)
    }

    var body: some View {
        HStack(spacing: theme.space.xs) {
            ForEach(Array(sequence.chords.enumerated()), id: \.offset) { index, chord in
                if index > 0 {
                    // Then: a dim arrow between a sequence's steps.
                    Image(systemName: "arrow.right")
                        .font(.system(size: (theme.typography.sizes[.caption] ?? 11) * 0.75, weight: .semibold))
                        .foregroundStyle(theme.dim.opacity(0.7))
                }
                HStack(spacing: 2) {
                    ForEach(Array(Self.caps(chord).enumerated()), id: \.offset) { _, cap in
                        // Square: as wide as tall, the symbol centered; a word (Esc, Space, F12) widens it.
                        Text(cap)
                            .font(theme.typography.data(.caption))
                            .foregroundStyle(text)
                            .padding(.horizontal, cap.count > 1 ? theme.length("keycap.padding.horizontal") : 0)
                            .frame(minWidth: side, minHeight: side)
                            .pitonShape(.s, fill: fill, border: border)
                    }
                }
            }
        }
        // Never squeezed: a row that offers a cap less than it needs would cut its padding, then its text.
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(KeyEquivalents.display(sequence))
    }

    private var fill: Color {
        switch level {
        case .base, .raised: theme.color("keycap.background")
        case .overlay: theme.color("keycap.overlay.background")
        }
    }

    /// Its outline: none on an overlay. Its fill there is translucent, so stroking the edge with the same color drew it
    /// twice and showed a ring; clear draws nothing.
    private var border: Color {
        switch level {
        case .base, .raised: theme.color("keycap.border.color")
        case .overlay: .clear
        }
    }

    private var text: Color {
        switch level {
        case .base, .raised: theme.color("keycap.text.color")
        case .overlay: theme.color("keycap.overlay.text.color")
        }
    }

    /// A keycap's side: the caption's line with room around it.
    private var side: CGFloat { (theme.typography.sizes[.caption] ?? 11) * 1.75 }

    /// A chord's caps: each modifier, then the key.
    @MainActor
    static func caps(_ chord: KeyChord) -> [String] {
        let display = KeyEquivalents.display(chord)
        let modifiers = chord.modifiers.sorted().map(\.symbol)
        let key = String(display.dropFirst(modifiers.joined().count))
        return modifiers + [key]
    }
}

/// A shortcut as one small muted chip (`⌥⌘F`), where keycaps would be louder than what they're beside: in a field at rest,
/// along a list's edge.
struct PitonKeyHint: View {
    let chord: KeyChord
    /// What it does, after it.
    var does: String?
    @Environment(\.theme) private var theme
    @Environment(\.surfaceLevel) private var level

    init(_ chord: KeyChord, _ does: String? = nil) {
        self.chord = chord
        self.does = does
    }

    var body: some View {
        HStack(spacing: theme.space.xs) {
            // The system's font draws the keys' symbols at their full size; the data font's are tiny.
            // The selector keeps iOS from drawing Return's as an emoji.
            Text(KeyEquivalents.display(chord) + "\u{FE0E}")
                .font(theme.typography.content(.caption))
                .padding(.horizontal, theme.space.xs)
                .frame(minWidth: side, minHeight: side)
                .pitonShape(.s, fill: fill, border: .clear, borderWidth: 0)
            if let does { Text(does).font(theme.typography.content(.footnote)) }
        }
        .foregroundStyle(theme.dim)
        .lineLimit(1)
        .fixedSize()
        .accessibilityElement(children: .combine)
    }

    private var side: CGFloat { (theme.typography.points(.caption) * 1.5).rounded() }

    /// Half a keycap's fill.
    private var fill: Color {
        switch level {
        case .base, .raised: theme.color("keycap.background").opacity(0.5)
        case .overlay: theme.color("keycap.overlay.background").opacity(0.5)
        }
    }
}

/// An action's current shortcut on a focus path, as keycaps: the first one the keymap gives it there, so it follows a
/// rebinding. Nothing when the action has no shortcut there.
struct PitonActionKeycap: View {
    let action: AppAction
    let path: [KeymapContext]
    @Environment(ActionHandler.self) private var handler

    var body: some View {
        if let binding = handler.keymap.sequences(for: action, on: path).first {
            PitonKeycap(binding.sequence)
        }
    }
}
