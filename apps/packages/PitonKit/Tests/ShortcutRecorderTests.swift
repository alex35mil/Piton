import Foundation
import Testing

@testable import PitonKit

/// ↩ saves, Esc or ⌘W cancel, ⌫ takes back the last chord; at most three chords; in literal mode every key is
/// recorded.
@Test func theRecorderSavesCancelsAndRecords() throws {
    var recorder = ShortcutRecorder()
    #expect(recorder.press(KeyChord(.return)) == .nothingToSave)
    #expect(recorder.press(KeyChord(.delete)) == .deleted, "nothing to take back")
    #expect(recorder.sequence == nil)
    #expect(recorder.press(KeyChord(.w, [.option])) == .recorded)
    #expect(recorder.press(KeyChord(.w)) == .recorded)
    #expect(recorder.press(KeyChord(.q)) == .recorded)
    #expect(recorder.press(KeyChord(.x)) == .full)
    // ⌫ takes back the last chord.
    #expect(recorder.press(KeyChord(.delete)) == .deleted)
    #expect(recorder.sequence == KeySequence([KeyChord(.w, [.option]), KeyChord(.w)]))
    #expect(recorder.press(KeyChord(.return)) == .save)
    #expect(recorder.press(KeyChord(.escape)) == .cancel)
    #expect(recorder.press(KeyChord(.w, [.command])) == .cancel)
    // ⌫ with a modifier, ⌘↩, and ⇧Esc are keys.
    recorder.clear()
    #expect(recorder.press(KeyChord(.delete, [.shift])) == .recorded)
    #expect(recorder.press(KeyChord(.return, [.command])) == .recorded)
    #expect(recorder.press(KeyChord(.escape, [.shift])) == .recorded)
    recorder.deleteLast()
    recorder.deleteLast()
    recorder.deleteLast()
    recorder.deleteLast()
    #expect(recorder.sequence == nil)
    // Literal: ↩, Esc, ⌘W, and ⌫ are recorded.
    var literal = ShortcutRecorder(mode: .literal)
    #expect(literal.press(KeyChord(.return)) == .recorded)
    #expect(literal.press(KeyChord(.escape)) == .recorded)
    #expect(literal.press(KeyChord(.delete)) == .recorded)
    #expect(literal.sequence?.chords.count == 3)
}
