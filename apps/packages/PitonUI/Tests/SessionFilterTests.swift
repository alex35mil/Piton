import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

/// A window over sessions 1 to 3, the newest first: 3 needs input, 2 works, 1 is idle. Its filter is remembered in a place
/// of its own.
@MainActor
private func filtering(_ defaults: UserDefaults? = nil) throws -> ActionHandler {
    let defaults = try defaults ?? #require(UserDefaults(suiteName: "filter-\(UUID().uuidString)"))
    let actions = ActionHandler(store: handler().store, filterPreferences: SessionFilterPreferences(defaults: defaults))
    actions.store.sessions = try sessions(.needsInput)
    return actions
}

private func sessions(_ third: SessionStatus) throws -> [SessionEntry] {
    try [(1, SessionStatus.idle), (2, .working), (3, third)].map { key, status in
        try liveSession(
            status, ["key": .integer(key), "created_at": .integer(key), "title": .string("Session \(key)")])
    }
}

/// The keys as the window takes them while the field has the caret.
@MainActor
private func press(_ actions: ActionHandler, _ chords: KeyChord...) -> Bool {
    chords.reduce(false) { _, chord in actions.activeOverlayKeys?.press(chord) ?? false }
}

/// Next and Previous Session go through what the filter shows; with the open session hidden, they start at the first.
@MainActor
@Test func theKeysGoThroughWhatTheFilterShows() throws {
    let actions = try filtering()
    actions.selected = .session(1)
    actions.sessionFilter.change { $0 = SessionFilter([.agent(.needsInput), .agent(.working)]) }
    #expect(actions.sessionList.order == [.session(3), .session(2)], "the open one doesn't match, and goes")
    actions.perform(.selectNextSession)
    #expect(actions.selected == .session(3))
    actions.perform(.selectNextSession)
    actions.perform(.selectNextSession)
    #expect(actions.selected == .session(2), "it stops at the last")
}

/// A session answered while the filter shows only those that need input keeps its row until another opens; a changed filter
/// lets go of it at once.
@MainActor
@Test func theOpenSessionKeepsItsRow() throws {
    let actions = try filtering()
    actions.sessionFilter.change { $0.toggle(.agent(.needsInput)) }
    actions.selected = .session(3)
    actions.store.sessions = try sessions(.working)
    #expect(actions.sessionList.order == [.session(3)] && actions.sessionList.kept == .session(3))
    actions.selected = .session(1)
    #expect(actions.sessionList.order.isEmpty)
    actions.store.sessions = try sessions(.needsInput)
    actions.selected = .session(3)
    actions.store.sessions = try sessions(.idle)
    actions.sessionFilter.change { $0.toggle(.agent(.working)) }
    #expect(actions.sessionList.order == [.session(2)], "not the one that was kept")
}

/// The field's keys come before the window's while it has the caret, and the sidebar has the focus then: ↩ opens the first
/// session a text finds, and Esc goes back a step at a time.
@MainActor
@Test func theFieldHasTheKeysWhileItsTypedIn() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    #expect(actions.activeOverlayKeys == nil)
    #expect(actions.canRun(.filterSidebar) && !actions.canRun(.clearSidebarFilter))
    actions.perform(.filterSidebar)
    #expect(model.wantsFocus && actions.sidebarRequests == 1)
    model.focusChanged(to: true)
    #expect(actions.focusedArea(in: nil) == .sidebar)
    #expect(actions.path == [.app], "a plain key bound in the list is a letter in the field")
    model.type("session 2")
    #expect(actions.sessionList.order == [.session(2)] && actions.canRun(.clearSidebarFilter))
    model.type("session")
    #expect(actions.outlinedRow?.listRow == .session(3))
    #expect(press(actions, KeyChord(.down), KeyChord(.return)))
    #expect(actions.selected == .session(2) && actions.focusedArea(in: nil) == .prompt)
    model.focusChanged(to: false)
    #expect(actions.activeOverlayKeys == nil)
    model.focusChanged(to: true)
    model.change { $0.toggle(.agent(.working)) }
    #expect(press(actions, KeyChord(.escape)) && model.input.typed.isEmpty && !model.filter.criteria.isEmpty)
    #expect(press(actions, KeyChord(.escape)) && !model.filter.isOn)
    #expect(press(actions, KeyChord(.escape)) && actions.focusedArea(in: nil) == .prompt)
}

/// The filter whose page is open.
@MainActor
private func openKind(_ model: SessionFilterModel) -> SessionCriterion.Kind? {
    if case .values(let kind, _) = model.page { kind } else { nil }
}

/// A filter's name opens its page, whose keys check values; nothing in the session list is outlined meanwhile. The caret
/// leaving closes it.
@MainActor
@Test func aFiltersPageHasTheKeys() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    model.focusChanged(to: true)
    model.type("agent")
    #expect(openKind(model) == .agent && actions.outlinedRow == nil)
    #expect(press(actions, KeyChord(.tab), KeyChord(.down), KeyChord(.tab)))
    #expect(model.filter.criteria == [.agent(.needsInput), .agent(.working)])
    #expect(press(actions, KeyChord(.tab, [.shift])))
    #expect(model.filter.criteria == [.agent(.needsInput)])
    #expect(press(actions, KeyChord(.return)) && model.page == nil && model.input.typed.isEmpty)
    model.type("agent")
    model.focusChanged(to: false)
    #expect(model.page == nil && model.input.typed.isEmpty && model.filter.criteria == [.agent(.needsInput)])
    // A tab typed by the iPad's on-screen key is the key.
    model.focusChanged(to: true)
    model.type("agent")
    model.type("agent\t")
    #expect(model.input.typed == "agent" && model.filter.criteria.isEmpty, "it unchecked the one it was on")
    model.press(.shiftTab)
    model.closeDialog()
    // iOS registers only the keys that do something: the text keeps the others.
    #expect(!model.chords.contains(KeyChord(.tab)) && model.chords.contains(KeyChord(.delete)))
}

/// ⌥⌘F in the field opens every filter, and closes them again; ⌘W closes the dialog, and is the window's without one.
@MainActor
@Test func theFieldsKeyOpensTheFilters() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    actions.perform(.filterSidebar)
    #expect(model.page == nil && model.wantsFocus)
    model.tookFocus()
    model.focusChanged(to: true)
    actions.perform(.filterSidebar)
    #expect(model.page == .filters(.project))
    actions.perform(.filterSidebar)
    #expect(model.page == nil)
    actions.perform(.filterSidebar)
    #expect(press(actions, KeyChord(.down), KeyChord(.return)) && openKind(model) == .agent)
    #expect(press(actions, KeyChord(.return)) && model.filter.criteria == [.agent(.needsInput)] && model.page == nil)
    let close = KeyChord(.w, [.command])
    #expect(!model.chords.contains(close) && !press(actions, close))
    model.open(.agent)
    #expect(model.chords.contains(close) && press(actions, close))
    #expect(model.page == nil && model.filter.criteria == [.agent(.needsInput)])
}

/// ⌫ and ⌥⌫ remove the last value, ⌘⌫ all of them; with text and no tags they're the text's.
@MainActor
@Test func theDeleteKeysRemoveValues() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    model.focusChanged(to: true)
    model.change { $0 = SessionFilter([.agent(.idle), .agent(.working), .agent(.failed), .stage(.ready)]) }
    #expect(press(actions, KeyChord(.delete)) && model.filter.criteria.count == 3)
    #expect(press(actions, KeyChord(.delete, [.option])) && model.filter.criteria == [.agent(.idle), .agent(.working)])
    model.type("fix")
    #expect(!press(actions, KeyChord(.delete, [.option])), "a word of the text")
    #expect(press(actions, KeyChord(.delete, [.command])) && !model.filter.isOn && model.input.typed.isEmpty)
    model.type("fix")
    #expect(!press(actions, KeyChord(.delete, [.command])))
}

/// In a window with one column the button's dialog is a sheet, which the caret leaving the field doesn't close, with a
/// field of its own for a page's values.
@MainActor
@Test func theButtonsSheet() throws {
    let model = try filtering().sessionFilter
    model.presentation = .sheet
    model.focusChanged(to: true)
    model.toggleDialog()
    model.focusChanged(to: false)
    #expect(model.sheet != nil && model.page == .filters(.project))
    model.open(.stage)
    model.query = "ready"
    #expect(model.query == "ready" && openKind(model) == .stage)
    #expect(!model.press(KeyChord(.delete, [.command])), "its field's own text")
    // Reset is a change of the page's: Enter closes without checking the row.
    model.click(.stage(.ready))
    model.clear(.stage)
    #expect(model.press(KeyChord(.return)) && !model.filter.isOn && model.sheet == nil)
    model.toggleDialog()
    model.change { $0.toggle(.agent(.idle)) }
    model.clear()
    #expect(!model.filter.isOn && model.page == nil && model.sheet == nil)
}

/// By touch alone the caret is never in the field, and the dialog still goes with it, and when another session opens.
@MainActor
@Test func theDialogGoesWithoutTheCaret() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    model.open(.agent)
    model.click(.agent(.working))
    #expect(!model.focused && model.page != nil)
    actions.selected = .session(2)
    #expect(model.page == nil && model.filter.criteria == [.agent(.working)])
    model.open(.agent)
    model.fieldGone()
    #expect(model.page == nil && model.filter.criteria == [.agent(.working)])
}

/// A new window starts with the values chosen before, and not the text.
@MainActor
@Test func aNewWindowHasTheFilter() throws {
    let defaults = try #require(UserDefaults(suiteName: "filter-\(UUID().uuidString)"))
    let first = try filtering(defaults)
    first.sessionFilter.change {
        $0.toggle(.agent(.working))
        $0.text = "session"
    }
    #expect(try filtering(defaults).sessionFilter.filter == SessionFilter([.agent(.working)]))
}

/// The Assistant isn't in the list, so the keys pass it by.
@MainActor
@Test func theAssistantIsntInTheList() throws {
    let actions = try filtering()
    actions.store.chats = [ChatEntry(chat: 1, subject: .app, name: "Assistant")]
    actions.select(chat: 1)
    #expect(!actions.sessionList.order.contains(.chat(1)))
    actions.perform(.selectPreviousSession)
    #expect(actions.selected == .session(3))
}

/// A project's number is its host's: on another host the filter keeps everything but the projects, on the same one all.
@MainActor
@Test func projectsLeaveTheFilterOnAnotherHost() throws {
    let defaults = try #require(UserDefaults(suiteName: "filter-\(UUID().uuidString)"))
    let project = SessionCriterion.project(.init(ProjectRef(id: 1, name: "app", path: "/p/app")))
    let first = try filtering(defaults).sessionFilter
    first.change { $0 = SessionFilter([project, .agent(.working)]) }
    first.reached("a")
    #expect(first.filter.criteria == [project, .agent(.working)], "chosen before the host said who it is")
    let again = try filtering(defaults).sessionFilter
    again.reached("a")
    #expect(again.filter.criteria == [project, .agent(.working)])
    let elsewhere = try filtering(defaults).sessionFilter
    elsewhere.reached("b")
    #expect(elsewhere.filter.criteria == [.agent(.working)])
    #expect(try filtering(defaults).sessionFilter.filter.criteria == [.agent(.working)], "and stays so")
}
