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

/// A filter's name opens its list, whose keys check values; nothing in the session list is outlined meanwhile. The caret
/// leaving closes it.
@MainActor
@Test func aFiltersListHasTheKeys() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    model.focusChanged(to: true)
    model.type("agent")
    #expect(model.list?.kind == .agent && actions.outlinedRow == nil)
    #expect(press(actions, KeyChord(.tab), KeyChord(.down), KeyChord(.tab)))
    #expect(model.filter.criteria == [.agent(.needsInput), .agent(.working)])
    #expect(press(actions, KeyChord(.tab, [.shift])))
    #expect(model.filter.criteria == [.agent(.needsInput)])
    #expect(press(actions, KeyChord(.return)) && model.list == nil && model.input.typed.isEmpty)
    model.type("agent")
    model.focusChanged(to: false)
    #expect(model.list == nil && model.input.typed.isEmpty && model.filter.criteria == [.agent(.needsInput)])
    // A tab typed by the iPad's on-screen key is the key.
    model.focusChanged(to: true)
    model.type("agent")
    model.type("agent\t")
    #expect(model.input.typed == "agent" && model.filter.criteria.isEmpty, "it unchecked the one it was on")
    model.press(.shiftTab)
    model.closeList()
    // iOS registers only the keys that do something: the text keeps the others.
    model.focusChanged(to: true)
    #expect(!model.chords.contains(KeyChord(.tab)) && model.chords.contains(KeyChord(.delete)))
}

/// The button's dialog: a filter's page and back with the keys, Clear closing it with the whole filter off.
@MainActor
@Test func theDialogGoesThroughTheFilters() throws {
    let actions = try filtering()
    let model = actions.sessionFilter
    model.openDialog()
    let dialog = try #require(model.dialog)
    #expect(actions.menu?.id == dialog.menu && actions.menu?.keys === dialog)
    #expect(dialog.press(KeyChord(.down)) && dialog.press(KeyChord(.return)))
    guard case .values(let list) = dialog.page else {
        Issue.record("expected the Agent page")
        return
    }
    #expect(list.kind == .agent)
    #expect(dialog.press(KeyChord(.return)) && model.filter.criteria == [.agent(.needsInput)])
    guard case .filters = dialog.page else {
        Issue.record("expected the filters again")
        return
    }
    #expect(!dialog.press(KeyChord(.escape)), "the menu's own: it closes")
    // Reset is a change of the page's: Enter goes back without checking the row again.
    dialog.open(.agent)
    dialog.reset()
    #expect(dialog.press(KeyChord(.return)) && model.filter.criteria.isEmpty)
    model.change { $0.toggle(.agent(.idle)) }
    model.clear()
    #expect(!model.filter.isOn && model.dialog == nil && actions.menu == nil)
    // A list open by typing gives way to the dialog.
    model.focusChanged(to: true)
    model.type("agent")
    model.openDialog()
    #expect(model.list == nil && model.dialog != nil)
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
    actions.store.chats = [ChatEntry(chat: 1, scope: .app, name: "Assistant")]
    actions.select(chat: 1)
    #expect(!actions.sessionList.order.contains(.chat(1)))
    actions.perform(.selectPreviousSession)
    #expect(actions.selected == .session(3))
}
