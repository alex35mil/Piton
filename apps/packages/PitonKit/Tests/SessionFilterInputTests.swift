import Foundation
import PitonBenchFixture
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
                    ["project": ProjectRef.at("/p/\(name)").json, "stage": .string(index == 3 ? "ready" : "planning")])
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
    /// The open page's values, and what its search row looks for, as `?text`.
    var rows: [String]? { list?.rows.map(Self.name) }
    var highlighted: String? { list?.highlighted.map(Self.name) }
    var kind: SessionCriterion.Kind? {
        if case .values(let kind, _) = input.page { kind } else { nil }
    }

    private var list: SessionFilterList? {
        if case .values(_, let list) = input.page { list } else { nil }
    }

    private static func name(_ row: SessionFilterList.Row) -> String {
        switch row {
        case .value(let choice): choice.name
        case .search(let text): "?\(text)"
        }
    }
}

/// Three letters of a filter's name open its page, which the words after it narrow; a card's word is a status.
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

/// A tag opens its page on what's checked in it, though typing would start on the first value that leaves something.
@Test func aTagOpensOnWhatsChecked() throws {
    var field = try Field([.stage(.ready), .project(.init(.at("/p/api")))])
    field.type("stage")
    #expect(field.highlighted == "Planning", "api's only one")
    field.open(.stage)
    #expect(field.highlighted == "Ready" && field.input.typed == "stage ", "words after it narrow the page")
    #expect(field.rows?.contains { $0.hasPrefix("?") } == false, "nothing was typed to look for")
    field.press(.enter)
    #expect(field.checked == ["Ready", "api"])
}

/// A filter's name isn't looked for in the sessions; any other text is.
@Test func aFiltersNameIsntLookedFor() throws {
    var field = try Field()
    field.type("fix")
    #expect(field.filter.text == "fix" && field.input.page == nil)
    field.type("proj")
    #expect(field.filter.text.isEmpty && field.kind == .project)
    #expect(field.rows == ["api", "billing", "blog", "site", "?proj"])
    field.type("proj b")
    #expect(field.rows == ["billing", "blog", "?proj b"] && field.highlighted == "billing")
    field.type("proj zebra")
    #expect(field.rows == ["?proj zebra"])
    field.press(.tab, .shiftTab, .down)
    #expect(field.filter.criteria.isEmpty, "nothing to check")
    field.press(.enter)
    #expect(field.input.page == nil && field.filter.text == "proj zebra", "it's looked for instead")
}

/// Enter takes the row it's on and closes, until a check was changed: then it only closes.
@Test func enterSelectsOrIsDone() throws {
    var field = try Field()
    field.type("proj bil")
    #expect(field.press(.enter) == .done)
    #expect(field.checked == ["billing"] && field.input.typed.isEmpty && field.input.page == nil)
    field.type("proj")
    #expect(field.highlighted == "billing", "the checked ones come first")
    field.press(.enter)
    #expect(field.checked == ["billing"], "a checked row stays checked")
    field = try Field()
    field.type("proj")
    field.press(.tab, .tab, .enter)
    #expect(field.checked == ["api", "billing"], "not the row it went on to")
    field.type("proj")
    field.input.click(.project(.init(.at("/p/site"))), filter: &field.filter)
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
    field = try Field([.project(.init(.at("/p/blog")))])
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
    var field = try Field([.project(.init(.at("/p/billing"))), .stage(.planning)])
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
    // Another filter's, while a page is open: the page is as it was.
    field.input.clear(.stage, filter: &field.filter)
    #expect(field.checked.isEmpty && field.kind == .project)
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

/// Esc goes from a filter's page to all of them, on that filter, and then closes; what was checked stays.
@Test func escapeGoesBack() throws {
    var field = try Field()
    field.type("proj")
    field.press(.tab)
    #expect(field.press(.escape) == .done)
    #expect(field.input.page == .filters(.project) && field.input.typed.isEmpty && field.checked == ["api"])
    field.press(.down, .enter)
    #expect(field.kind == .agent && field.input.typed == "agent ")
    field.press(.escape, .up, .up)
    #expect(field.input.page == .filters(.lastActivity), "past the first, the last")
    #expect(field.press(.tab) == .done && field.input.page == .filters(.lastActivity), "nothing to check here")
    #expect(field.press(.escape) == .done && field.input.page == nil && field.checked == ["api"])
}

/// The last row looks for the text that names a filter, and nothing opens again until the field is empty.
@Test func theSearchRowLooksForTheText() throws {
    var field = try Field()
    field.type("draft")
    #expect(field.rows == ["Has Draft", "No Draft", "?draft"] && field.highlighted == "No Draft")
    field.press(.up, .up)
    #expect(field.highlighted == "?draft", "before the first, the last")
    #expect(field.press(.enter) == .done)
    #expect(field.input.page == nil && field.filter.text == "draft" && field.input.typed == "draft")
    field.type("draft plan")
    #expect(field.input.page == nil && field.filter.text == "draft plan")
    field.type("")
    field.type("draft")
    #expect(field.kind == .draft)
}

/// In text, Esc clears it, then the filter, then leaves; the arrows and Enter are the session list's.
@Test func keysInTextAreTheListsAndTheFilters() throws {
    var field = try Field([.project(.init(.at("/p/api"))), .stage(.ready), .project(.init(.at("/p/blog")))])
    field.type("fix")
    #expect(field.press(.up) == .moveRow(-1) && field.press(.down) == .moveRow(1))
    #expect(field.press(.enter) == .openRow && field.press(.tab) == .ignored && field.press(.shiftTab) == .ignored)
    #expect(field.press(.deleteBackward) == .ignored, "the text's own")
    #expect(field.press(.escape) == .done && field.input.typed.isEmpty && field.filter.text.isEmpty)
    #expect(field.checked.count == 3)
    field.press(.deleteBackward)
    #expect(
        field.filter.criteria == [.project(.init(.at("/p/api"))), .project(.init(.at("/p/blog")))],
        "the last tag's last value")
    #expect(field.press(.escape) == .done && !field.filter.isOn)
    #expect(field.press(.escape) == .leave)
    #expect(field.press(.deleteBackward) == .ignored)
}

/// ⌘⌫ empties the field with its tags, whatever is open; without tags it's the text's own.
@Test func deleteAllClearsTheTags() throws {
    var field = try Field([.project(.init(.at("/p/api"))), .stage(.ready)])
    field.type("fix")
    #expect(field.press(.deleteAll) == .done && !field.filter.isOn && field.input.typed.isEmpty)
    #expect(field.press(.deleteAll) == .ignored)
    field.type("proj")
    #expect(field.press(.deleteAll) == .ignored)
    field.press(.tab)
    #expect(field.press(.deleteAll) == .done && !field.filter.isOn && field.input.page == nil)
}

/// A value's name opens its filter's page on it, and is looked for in the sessions until a value is checked.
@Test func aValuesNameOpensItsPage() throws {
    var field = try Field()
    field.type("n")
    #expect(field.input.page == nil && field.filter.text == "n", "one letter could mean too much")
    field.type("need")
    #expect(field.kind == .agent && field.highlighted == "Needs input" && field.filter.text == "need")
    #expect(field.rows == ["Needs input", "Failed", "Working", "Idle", "Stopped", "?need"], "all of the page")
    field.press(.tab)
    #expect(field.checked == ["Needs input"] && field.filter.text.isEmpty && field.input.typed == "need")
    field.type("needs")
    #expect(field.filter.text.isEmpty, "the value was meant")
    field.press(.enter)
    #expect(field.checked == ["Needs input"] && field.input.typed.isEmpty && field.input.page == nil)
}

/// The value a text means: the one of that name, else one that starts with it, else one with a later word that does,
/// whatever it would leave.
@Test func theValueATextMeans() throws {
    var field = try Field()
    let meant = [
        "re": "Ready", "read": "Read", "bl": "blog", "blocked": "Blocked", "input": "Needs input", "week": "This Week",
    ]
    for (text, value) in meant {
        field.type("")
        field.type(text)
        #expect(field.highlighted == value, "\(text)")
    }
    field.type("ead")
    #expect(field.input.page == nil, "not inside a word")
}

/// Closing the dialog without its keys keeps a text that's looked for, and no filter's name, nor a text whose value was
/// checked.
@Test func dismissingKeepsTheText() throws {
    var field = try Field()
    field.type("need")
    field.input.dismiss(filter: &field.filter)
    #expect(field.input.page == nil && field.input.typed == "need" && field.filter.text == "need")
    field.type("needs")
    #expect(field.input.page == nil, "it stays closed")
    field.type("")
    field.type("need")
    field.press(.tab)
    field.input.dismiss(filter: &field.filter)
    #expect(field.input.typed.isEmpty && field.filter.text.isEmpty && field.checked == ["Needs input"])
    field.type("proj")
    field.input.dismiss(filter: &field.filter)
    #expect(field.input.typed.isEmpty && field.filter.text.isEmpty)
}

/// Every filter can be opened over a text that's looked for, which comes back after a page's name took its place.
@Test func theFiltersKeepTheText() throws {
    var field = try Field()
    field.type("fix")
    field.input.openFilters(filter: &field.filter)
    #expect(field.input.page == .filters(.project) && field.filter.text == "fix")
    field.press(.enter)
    #expect(field.input.typed == "project " && field.filter.text == "fix")
    field.press(.enter)
    #expect(field.checked == ["api"] && field.input.typed == "fix" && field.filter.text == "fix")
    #expect(field.input.page == nil)
}
