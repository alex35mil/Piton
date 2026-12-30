import Foundation
import Testing

@testable import PitonKit

/// A daemon state whose `workspace.widgets.shown` is `value`, as the host pushes it.
private func state(_ value: JSON) throws -> DaemonState {
    let setting: JSON = .object([
        "key": .string(SessionWidgetPreferences.key), "scope": .string("client"), "value": value,
        "location": .object(["kind": .string("devices"), "sections": .object([:]), "section": .null]),
        "value_type": .object([
            "kind": .string("session_widgets"),
            "widgets": .array(
                SessionWidget.allCases.map { .object(["name": .string($0.rawValue), "extends": .bool(true)]) }),
        ]),
        "applies": .object(["kind": .string("live")]),
        "place": .object([
            "section": .string("workspace"), "subsection": .string("Widgets"), "advanced": .bool(false),
        ]),
        "title": .string("Shown"),
    ])
    let json: JSON = .object([
        "version": .string("0.1.0 (abc)"), "host_id": .string("h"), "keep_awake": .bool(true), "awake": .bool(false),
        "push_notifications": .bool(false), "badge": .integer(0),
        "sessions": .integer(0),
        "logging": .object(["policy": .object(["mode": .string("info")]), "default": .string("info")]),
        "settings_error": .null, "credential_refresh": .object(["state": .string("none")]),
        "keyboard_shortcuts": .array([]), "session_flags": .array([]), "settings_sections": .array([]),
        "status_labels": .object([
            "starting": .string("Starting"), "planning": .string("Planning"), "implementing": .string("Implementing"),
            "blocked": .string("Blocked"),
            "ready": .string("Ready"), "shipped": .string("Shipped"), "canceled": .string("Canceled"),
            "working": .string("Working"),
            "idle": .string("Idle"), "needs_input": .string("Needs input"), "stopping": .string("Stopping"),
            "stopped": .string("Stopped"),
        ]),
        "theme": .object([
            "error": .string("no theme"), "contrast": .array([]), "themes": .array([]), "tokens": .array([]),
            "customizations": .array([]),
        ]),
        "settings": .array([setting]),
    ])
    return try json.decode(DaemonState.self)
}

private func entry(_ widget: SessionWidget, extended: Bool = false) -> SessionWidgetList.Entry {
    SessionWidgetList.Entry(widget: widget, extended: extended)
}

/// Names and tables, in order, each widget once; names this app doesn't know are skipped. Not a list: unset.
@Test func aWidgetListReadsNamesAndTables() throws {
    let list = try #require(
        SessionWidgetList(
            .array([
                .object(["name": .string("work"), "extended": .bool(true)]), .string("future"), .string("limits"),
                .object(["name": .string("diff")]), .string("work"), .object(["extended": .bool(true)]),
            ])))
    #expect(list.entries == [entry(.work, extended: true), entry(.limits), entry(.diff)])
    #expect(list.widgets == [.work, .limits, .diff])
    #expect(list.extended == [.work])
    #expect(SessionWidgetList(.null) == nil)
    #expect(SessionWidgetList(nil) == nil)
    #expect(SessionWidgetList.all.widgets == SessionWidget.allCases)
    #expect(SessionWidgetList.all.extended.isEmpty)
}

/// What Settings writes: a widget with no option set by its name, an extended one as a table. Extending a widget and
/// switching it back gives the list it started from.
@Test func settingsEditsTheWholeList() throws {
    let start = try #require(SessionWidgetList(.array([.string("work"), .string("diff")])))
    let extended = start.extending(.diff, true)
    #expect(
        extended.json == .array([.string("work"), .object(["name": .string("diff"), "extended": .bool(true)])]))
    #expect(extended.extending(.diff, false).json == start.json, "back to the names")
    #expect(start.extending(.context, true) == start, "not listed")

    #expect(start.showing(.limits, true).widgets == [.work, .diff, .limits], "shown last")
    #expect(extended.showing(.diff, false).json == .array([.string("work")]))
    #expect(extended.showing(.diff, false).showing(.diff, true).json == start.json, "shown again in its default form")

    #expect(extended.ordered([.diff, .work]).entries == [entry(.diff, extended: true), entry(.work)])
    #expect(extended.ordered([.limits, .diff]).widgets == [.diff, .work], "only the listed ones, none lost")
}

@Test func theWidgetsAreTheHostsThenTheCacheThenAll() throws {
    let suite = "piton.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let preferences = SessionWidgetPreferences(defaults: defaults)
    #expect(preferences.widgets(nil) == .all)

    let set = try state(.array([.string("limits"), .object(["name": .string("work"), "extended": .bool(true)])]))
    #expect(preferences.widgets(set).entries == [entry(.limits), entry(.work, extended: true)])
    preferences.cache(set)
    #expect(preferences.widgets(nil).entries == [entry(.limits), entry(.work, extended: true)], "offline: the cache")

    let unset = try state(.null)
    #expect(preferences.widgets(unset) == .all)
    preferences.cache(unset)
    #expect(preferences.widgets(nil) == .all, "the cache follows the host")
}

@Test func switchingAWidgetsModeChangesItInThatSessionAlone() {
    var modes = SessionWidgetModes()
    #expect(modes.extended(.work, in: 1, defaults: [.diff]) == false, "the setting's mode until switched")
    #expect(modes.extended(.diff, in: 1, defaults: [.diff]))
    modes.toggle(.work, in: 1, defaults: [.diff])
    modes.toggle(.diff, in: 1, defaults: [.diff])
    #expect(modes.extended(.work, in: 1, defaults: [.diff]))
    #expect(modes.extended(.diff, in: 1, defaults: [.diff]) == false)
    #expect(modes.extended(.work, in: 2, defaults: [.diff]) == false, "another session keeps the setting's")
    #expect(modes.extended(.diff, in: 2, defaults: [.diff]))
    // A switched widget keeps its session's mode when the setting changes; the others follow the setting.
    #expect(modes.extended(.work, in: 1, defaults: []))
    #expect(modes.extended(.environment, in: 1, defaults: [.environment]))
    modes.toggle(.work, in: 1, defaults: [])
    #expect(modes.extended(.work, in: 1, defaults: [.work]) == false, "switched back, it's the session's still")
}
