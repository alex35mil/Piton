import PitonKit
import Testing

@testable import PitonUI

/// The box names the gates that ask, all or none in a word; a compact width counts them.
@MainActor @Test func theBoxNamesTheGatesThatAsk() {
    let all = Gates(plan: true, submit: true, ship: true)
    let none = Gates(plan: false, submit: false, ship: false)
    let two = Gates(plan: true, submit: true, ship: false)
    let one = Gates(plan: false, submit: false, ship: true)
    #expect(GatesControl.label(all, compact: false) == "Gates: All")
    #expect(GatesControl.label(none, compact: false) == "Gates: None")
    #expect(GatesControl.label(two, compact: false) == "Gates: Plan & Submit")
    #expect(GatesControl.label(one, compact: false) == "Gates: Ship")
    #expect(GatesControl.label(.defaults, compact: false) == "Gates: Submit & Ship")
    #expect(GatesControl.label(two, compact: true) == "Gates: 2")
    #expect(GatesControl.label(one, compact: true) == "Gates: 1")
    #expect(GatesControl.label(all, compact: true) == "Gates: All")
    #expect(GatesControl.label(none, compact: true) == "Gates: None")
}

/// The box's tooltip says in words where the agent asks and where it goes on.
@MainActor @Test func theTooltipSaysWhereTheAgentAsksAndGoesOn() {
    #expect(
        GatesControl.summary(Gates(plan: true, submit: true, ship: true)) == "Asks you before Plan, Submit, and Ship")
    #expect(
        GatesControl.summary(Gates(plan: false, submit: false, ship: false))
            == "Goes on without asking before Plan, Submit, and Ship")
    #expect(
        GatesControl.summary(.defaults) == "Asks you before Submit and Ship; goes on without asking before Plan")
}

/// ↑↓ move the highlight, Space and ↩ flip the highlighted gate (the change goes out at once), Esc closes.
@MainActor @Test func theDialogsKeysMoveAndFlip() {
    var changes: [Gates] = []
    var closed = false
    var flipped: [Gates.Gate] = []
    let dialog = GatesDialog(
        gates: .defaults,
        change: {
            changes.append($0)
            flipped.append($1)
        }, close: { closed = true })
    #expect(dialog.focus == .plan)
    #expect(dialog.press(KeyChord(.up)) && dialog.focus == .plan, "stays at the top")
    #expect(dialog.press(KeyChord(.space)))
    #expect(changes.last == Gates(plan: true, submit: true, ship: true))
    #expect(dialog.press(KeyChord(.down)) && dialog.press(KeyChord(.down)) && dialog.press(KeyChord(.down)))
    #expect(dialog.focus == .ship, "stays at the bottom")
    #expect(dialog.press(KeyChord(.return)))
    #expect(changes.last == Gates(plan: true, submit: true, ship: false))
    // Turned back while the dialog is open, after the host's answer: it goes out as a change of its own.
    dialog.gates = Gates(plan: true, submit: true, ship: false)
    #expect(dialog.press(KeyChord(.return)))
    #expect(changes.last?.ship == true && flipped == [.plan, .ship, .ship])
    #expect(!dialog.press(KeyChord(.left)), "not its key")
    #expect(dialog.press(KeyChord(.escape)) && closed)
}
