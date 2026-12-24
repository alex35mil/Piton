import PitonKit
import Testing

@testable import PitonUI

/// What closing the shortcut recorder's bubble does with the keys it shows.
@MainActor
struct KeyboardSettingsTests {
    private let sequence = KeySequence([KeyChord(.w, [.option]), KeyChord(.w)])

    private func verdict(_ kind: ShortcutVerdict, _ places: [KeymapPlace] = []) -> KeyboardSettings.Verdict {
        KeyboardSettings.Verdict(kind: kind, sequence: sequence, places: places)
    }

    @Test func closingSetsKeysThatCanBeSet() {
        #expect(verdict(.ready(note: nil)).outcome(of: .plain) == .set(sequence, nil))
        #expect(verdict(.ready(note: "Outside")).outcome(of: .plain) == .set(sequence, nil))
    }

    @Test func closingChangesNothingWithoutUsableKeys() {
        let waiting = KeyboardSettings.Verdict(kind: .waiting, sequence: nil, places: [])
        #expect(waiting.outcome(of: .plain) == .unchanged)
        #expect(verdict(.refused("Taken")).outcome(of: .plain) == .unchanged)
    }

    @Test func cancelingChangesNothing() {
        #expect(verdict(.ready(note: nil)).outcome(of: .cancel) == .unchanged)
        #expect(verdict(.conflict("Used", swap: true)).outcome(of: .cancel) == .unchanged)
    }

    @Test func aConflictNeedsItsAnswer() throws {
        // ⌘P is the command palette's by default.
        let check = KeymapEditor(file: [], scope: .allDevices, device: .mac).check(
            KeySequence([KeyChord(.p, [.command])]), for: .startSession, in: .app, replacing: nil)
        guard case .conflicts(let places, _) = check else {
            Issue.record("no conflict: \(check)")
            return
        }
        let place = try #require(places.first)
        #expect(verdict(.conflict("Used", swap: true), [place]).outcome(of: .plain) == .unchanged)
        #expect(verdict(.conflict("Used", swap: true), [place]).outcome(of: .swap) == .set(sequence, .swap(place)))
        #expect(verdict(.conflict("Used", swap: false), [place]).outcome(of: .swap) == .unchanged)
        #expect(
            verdict(.conflict("Used", swap: false), [place]).outcome(of: .replace) == .set(sequence, .replace([place])))
    }
}
