import Foundation

/// Recording a shortcut in Settings › Keyboard's bubble: what each key press does. In `commands` mode ↩, Esc, and ⌘W
/// close the bubble, and a plain ⌫ takes back the last chord typed; every other key is the next chord (⇧⌫, ⌘⌫, and ⌘↩
/// are keys). In `literal` mode every key is a chord, ↩, Esc, ⌘W, and ⌫ included, and the bubble closes with a click.
/// What's recorded when it closes is what its owner sets. A sequence has at most `maxChords`.
public struct ShortcutRecorder: Sendable, Hashable {
    public enum Mode: Sendable, Hashable {
        /// ↩, Esc, and ⌘W close, ⌫ takes back a chord.
        case commands
        /// Every key is recorded.
        case literal
    }

    /// What a press did.
    public enum Outcome: Sendable, Equatable {
        /// The chord was added.
        case recorded
        /// The last chord was taken back (none left: nothing happened).
        case deleted
        /// The sequence is full: the chord was dropped.
        case full
        /// Close, with what's recorded.
        case close
    }

    public static let maxChords = 3

    public private(set) var chords: [KeyChord] = []
    public var mode: Mode = .commands

    public init(mode: Mode = .commands) {
        self.mode = mode
    }

    /// The sequence recorded so far, when there is one.
    public var sequence: KeySequence? { chords.isEmpty ? nil : KeySequence(chords) }

    public mutating func press(_ chord: KeyChord) -> Outcome {
        switch mode {
        case .commands:
            if [KeyChord(.return), KeyChord(.escape), KeyChord(.w, [.command])].contains(chord) { return .close }
            if chord == KeyChord(.delete) {
                deleteLast()
                return .deleted
            }
        case .literal:
            break
        }
        guard chords.count < Self.maxChords else { return .full }
        chords.append(chord)
        return .recorded
    }

    /// Starts over.
    public mutating func clear() {
        chords = []
    }

    /// Takes back the last chord typed.
    public mutating func deleteLast() {
        if !chords.isEmpty { chords.removeLast() }
    }
}
