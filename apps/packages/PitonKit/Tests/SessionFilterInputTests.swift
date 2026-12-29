import Foundation
import Testing

@testable import PitonKit

/// The field over a list of projects `api`, `billing`, `blog`, and `site`, a session in each.
private struct Field {
    var input = SessionFilterInput()
    var filter = SessionFilter()
    let groups: [ProjectGroup]

    init(_ criteria: [SessionCriterion] = []) throws {
        filter = SessionFilter(criteria)
        groups = Store.group(
            try ["api", "billing", "blog", "site"].enumerated().map { index, name in
                try ListedSessions.session(
                    Int64(index + 1),
                    ["project": .string("/p/\(name)"), "stage": .string(index == 3 ? "ready" : "planning")])
            })
    }

    private var choices: SessionFilterInput.Choices {
        { [groups] in SessionFilterChoices(groups, filter: $0, labels: .builtIn, flags: [], current: nil) }
    }

    mutating func type(_ text: String) { input.type(text, filter: &filter, choices: choices) }

    @discardableResult
    mutating func press(_ keys: SessionFilterInput.Key...) -> SessionFilterInput.Outcome {
        keys.reduce(.ignored) { _, key in input.press(key, filter: &filter, choices: choices) }
    }

    mutating func open(_ kind: SessionCriterion.Kind) { input.open(kind, filter: &filter, choices: choices) }

    /// The names checked, in the order they were.
    var checked: [String] { filter.criteria.map { choices(filter).name($0) } }
    var highlighted: String? { input.list?.highlighted?.name }
    var offers: [String] { input.offers(filter: filter, choices: choices).map(\.name) }
}

/// Three letters of a filter's name open its values, which the words after it narrow; a card's word is a status.
@Test func aFiltersNameOpensItsList() {
    let asked = { (text: String) in SessionFilterInput.asked(text).map { "\($0.kind)|\($0.query)" } }
    #expect(asked("pr") == nil)
    #expect(asked("pro") == "project|" && asked("Project") == "project|")
    #expect(asked("proj bil") == "project|bil")
    #expect(asked("sta") == "stage|" && asked("status") == "agent|" && asked("stat idle") == "agent|idle")
    #expect(asked("last") == "lastActivity|" && asked("activity") == "lastActivity|")
    #expect(asked("last act") == "lastActivity|" && asked("last activity old") == "lastActivity|old")
    #expect(asked("last week") == "lastActivity|week")
    #expect(asked("projects") == nil && asked("fix project") == nil && asked("") == nil)
}

/// A tag opens its list on what's checked in it, though typing would start on the first value that leaves something.
@Test func aTagOpensOnWhatsChecked() throws {
    var field = try Field([.stage(.ready), .project("/p/api")])
    field.type("stage")
    #expect(field.highlighted == "Planning", "api's only one")
    field.open(.stage)
    #expect(field.highlighted == "Ready" && field.input.typed == "stage")
    field.press(.enter)
    #expect(field.checked == ["Ready", "api"])
}

/// While a list is open its text isn't looked for in the sessions; any other is.
@Test func aListsTextIsntLookedFor() throws {
    var field = try Field()
    field.type("fix")
    #expect(field.filter.text == "fix" && field.input.list == nil)
    field.type("proj")
    #expect(field.filter.text.isEmpty && field.input.list?.kind == .project)
    #expect(field.input.list?.rows.map(\.name) == ["api", "billing", "blog", "site"])
    field.type("proj b")
    #expect(field.input.list?.rows.map(\.name) == ["billing", "blog"] && field.highlighted == "billing")
    field.type("proj zebra")
    #expect(field.input.list?.rows.isEmpty == true && field.highlighted == nil)
    field.press(.tab, .shiftTab, .down, .enter)
    #expect(field.filter.criteria.isEmpty && field.input.typed.isEmpty)
}

/// Enter takes the row it's on and closes, until a check was changed: then it only closes.
@Test func enterSelectsOrIsDone() throws {
    var field = try Field()
    field.type("proj bil")
    #expect(field.press(.enter) == .done)
    #expect(field.checked == ["billing"] && field.input.typed.isEmpty && field.input.list == nil)
    field.type("proj")
    #expect(field.highlighted == "billing", "the checked ones come first")
    field.press(.enter)
    #expect(field.checked == ["billing"], "a checked row stays checked")
    field = try Field()
    field.type("proj")
    field.press(.tab, .tab, .enter)
    #expect(field.checked == ["api", "billing"], "not the row it went on to")
    field.type("proj")
    field.input.click(.project("/p/site"), filter: &field.filter)
    field.press(.enter)
    #expect(field.checked == ["api", "billing", "site"], "a click counts as Tab does")
}

/// Shift-Tab right after Tab takes the Tabs back, one each, whatever the rows were before.
@Test func shiftTabTakesTabsBack() throws {
    var field = try Field()
    field.type("proj")
    field.press(.tab, .tab, .shiftTab)
    #expect(field.checked == ["api"] && field.highlighted == "billing")
    field.press(.shiftTab)
    #expect(field.checked.isEmpty && field.highlighted == "api")
    // The row it went on to was checked already: it stays.
    field = try Field([.project("/p/blog")])
    field.type("proj b")
    #expect(field.highlighted == "blog", "the checked ones come first")
    field.press(.down, .tab)
    #expect(field.checked == ["blog", "billing"] && field.highlighted == "blog", "past the last, the first")
    field.press(.shiftTab)
    #expect(field.checked == ["blog"] && field.highlighted == "billing")
    // A Tab that unchecked is taken back too.
    field.press(.up, .tab)
    #expect(field.checked.isEmpty)
    field.press(.shiftTab)
    #expect(field.checked == ["blog"] && field.highlighted == "blog")
    // One value in another's place, both as they were.
    field = try Field([.unread(.unread)])
    field.type("unread")
    #expect(field.highlighted == "Read", "Unread would leave nothing")
    field.press(.tab)
    #expect(field.checked == ["Read"])
    field.press(.shiftTab)
    #expect(field.checked == ["Unread"])
}

/// A filter's values let go by a click are a change like any: Enter only closes, and there's no Tab to take back.
@Test func clearingAFilterIsAChange() throws {
    var field = try Field([.project("/p/billing"), .stage(.planning)])
    field.open(.project)
    #expect(field.highlighted == "billing")
    field.input.clear(.project, filter: &field.filter)
    field.press(.enter)
    #expect(field.checked == ["Planning"], "not checked again")
    field.type("proj")
    field.press(.tab)
    field.input.clear(.project, filter: &field.filter)
    field.press(.shiftTab)
    #expect(field.checked == ["Planning"], "nothing comes back")
    // Another filter's, while a list is open: the list is as it was.
    field.input.clear(.stage, filter: &field.filter)
    #expect(field.checked.isEmpty && field.input.list?.kind == .project)
}

/// Anywhere else, Shift-Tab unchecks the row it's on and goes up, and never checks one.
@Test func shiftTabUnchecksTheRowItsOn() throws {
    var field = try Field()
    field.type("proj")
    field.press(.tab, .tab, .up, .shiftTab)
    #expect(field.checked == ["api"] && field.highlighted == "api", "billing unchecked, then up")
    field.press(.shiftTab)
    #expect(field.checked.isEmpty && field.highlighted == "api", "it stops at the top")
    field.press(.down, .down, .shiftTab)
    #expect(field.checked.isEmpty && field.highlighted == "billing", "an unchecked one: only up")
    field.press(.enter)
    #expect(field.checked.isEmpty, "checks were changed: done")
}

/// Esc in a list looks for its text instead, until the field is empty.
@Test func escapeSearchesAsText() throws {
    var field = try Field()
    field.type("draft")
    #expect(field.input.list?.kind == .draft)
    #expect(field.press(.escape) == .done)
    #expect(field.input.list == nil && field.filter.text == "draft" && field.input.typed == "draft")
    field.type("draft plan")
    #expect(field.input.list == nil && field.filter.text == "draft plan")
    field.type("")
    field.type("draft")
    #expect(field.input.list?.kind == .draft)
}

/// In text, Esc clears it, then the filter, then leaves; the arrows and Enter are the session list's.
@Test func keysInTextAreTheListsAndTheFilters() throws {
    var field = try Field([.project("/p/api"), .stage(.ready), .project("/p/blog")])
    field.type("fix")
    #expect(field.press(.up) == .moveRow(-1) && field.press(.down) == .moveRow(1))
    #expect(field.press(.enter) == .openRow && field.press(.shiftTab) == .ignored)
    #expect(field.press(.deleteBackward) == .ignored, "the text's own")
    #expect(field.press(.escape) == .done && field.input.typed.isEmpty && field.filter.text.isEmpty)
    #expect(field.checked.count == 3)
    field.press(.deleteBackward)
    #expect(field.filter.criteria == [.project("/p/api"), .project("/p/blog")], "the last tag's last value")
    #expect(field.press(.escape) == .done && !field.filter.isOn)
    #expect(field.press(.escape) == .leave)
    #expect(field.press(.deleteBackward) == .ignored)
}

/// Any other text offers the values it could mean, those that start with it first; Tab takes the first.
@Test func textOffersValues() throws {
    var field = try Field()
    field.type("rea")
    #expect(field.offers == ["Ready", "Read"], "every one that would leave something")
    #expect(field.press(.tab) == .done)
    #expect(field.checked == ["Ready"] && field.input.typed.isEmpty && !field.filter.isOn == false)
    #expect(field.filter.text.isEmpty)
    field.type("b")
    #expect(field.offers.isEmpty, "none of them is Ready")
    #expect(field.press(.tab) == .ignored)
    field.type("proj")
    #expect(field.offers.isEmpty, "a list is open")
    field = try Field()
    field.type("draft")
    field.press(.escape)
    #expect(field.offers == ["No Draft"], "a word inside its name; Has Draft would leave nothing")
}
