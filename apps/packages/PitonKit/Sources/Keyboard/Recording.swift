import Foundation

/// Recording a shortcut in Settings › Keyboard's bubble: what each key press does. In `commands` mode ↩ saves, Esc or
/// ⌘W cancel, and a plain ⌫ takes back the last chord typed; every other key is the next chord (⇧⌫, ⌘⌫, and ⌘↩ are
/// keys). In `literal` mode every key is a chord, ↩, Esc, ⌘W, and ⌫ included, and the bubble's buttons save, cancel,
/// and take back. A sequence has at most `maxChords`.
public struct ShortcutRecorder: Sendable, Hashable {
    public enum Mode: Sendable, Hashable {
        /// ↩ saves, Esc and ⌘W cancel, ⌫ takes back a chord.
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
        /// Save what's recorded.
        case save
        /// ↩ with nothing recorded: nothing to save.
        case nothingToSave
        /// Close without saving.
        case cancel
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
            if chord == KeyChord(.escape) || chord == KeyChord(.w, [.command]) { return .cancel }
            if chord == KeyChord(.return) { return chords.isEmpty ? .nothingToSave : .save }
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
