import Foundation
import Testing

@testable import PitonKit

private func setting(_ key: String, _ value: JSON, type: JSON) -> JSON {
    .object([
        "key": .string(key),
        "scope": .string("client"),
        "value": value,
        "location": .object([
            "kind": .string("devices"), "sections": .object(["mac": value]), "section": .string("mac"),
        ]),
        "value_type": type,
        "applies": .object(["kind": .string("live")]),
        "place": .object(["section": .string("workspace"), "subsection": .string("Layout"), "advanced": .bool(false)]),
        "title": .string(key),
    ])
}

private func state(width: JSON, cards: JSON = .null, diff: JSON = .null) throws -> DaemonState {
    let json: JSON = .object([
        "version": .string("0.1.0 (abc)"),
        "host_id": .string("h"),
        "keep_awake": .bool(true),
        "push_notifications": .bool(false),
        "badge": .integer(0),
        "awake": .bool(false),
        "sessions": .integer(0),
        "logging": .object(["policy": .object(["mode": .string("info")]), "default": .string("info")]),
        "settings_error": .null,
        "credential_refresh": .object(["state": .string("none")]),
        "keyboard_shortcuts": .array([]), "session_flags": .array([]),
        "status_labels": .object([
            "starting": .string("Starting"), "planning": .string("Planning"), "implementing": .string("Implementing"),
            "blocked": .string("Blocked"),
            "ready": .string("Ready"), "shipped": .string("Shipped"), "canceled": .string("Canceled"),
            "working": .string("Working"),
            "idle": .string("Idle"), "needs_input": .string("Needs input"), "stopping": .string("Stopping"),
            "stopped": .string("Stopped"),
        ]),
        "settings_sections": .array([]),
        "theme": .object([
            "error": .string("no theme"), "contrast": .array([]), "themes": .array([]), "tokens": .array([]),
            "customizations": .array([]),
        ]),
        "settings": .array([
            setting(
                LayoutPreferences.columnMaxWidthKey, width,
                type: .object([
                    "kind": .string("integer"), "min": .integer(480), "max": .integer(2400), "step": .integer(20),
                    "unit": .string("pt"),
                ])),
            setting(LayoutPreferences.sessionCardsKey, cards, type: .object(["kind": .string("text")])),
            setting(LayoutPreferences.diffLayoutKey, diff, type: .object(["kind": .string("text")])),
        ]),
    ])
    return try json.decode(DaemonState.self)
}

@Test func theColumnWidthIsTheHostsThenTheCacheThenTheDefault() throws {
    let suite = "piton.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let layout = LayoutPreferences(defaults: defaults)
    let fallback = LayoutPreferences.defaultColumnMaxWidth

    // Offline before any host: the default.
    #expect(layout.columnMaxWidth(nil) == fallback)

    let set = try state(width: .integer(1200))
    #expect(layout.columnMaxWidth(set) == 1200)
    // Offline after: the host's last value.
    layout.cache(set)
    #expect(layout.columnMaxWidth(nil) == 1200)

    // The host unset it: the default, online and offline.
    let unset = try state(width: .null)
    #expect(layout.columnMaxWidth(unset) == fallback)
    layout.cache(unset)
    #expect(layout.columnMaxWidth(nil) == fallback)
}

@Test func clientPreferencesCacheTheLayoutToo() throws {
    let suite = "piton.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    ClientPreferences(defaults: defaults).cache(try state(width: .integer(960)))
    #expect(LayoutPreferences(defaults: defaults).columnMaxWidth(nil) == 960)
}

@Test func aDiffOpensAsTheHostSaysThenTheCacheThenByWidth() throws {
    let suite = "piton.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let layout = LayoutPreferences(defaults: defaults)

    #expect(layout.diffLayout(nil) == .auto)
    let sides = try state(width: .null, diff: .string("side_by_side"))
    #expect(layout.diffLayout(sides) == .sideBySide)
    layout.cache(sides)
    #expect(layout.diffLayout(nil) == .sideBySide)
    layout.cache(try state(width: .null))
    #expect(layout.diffLayout(nil) == .auto)

    #expect(DiffLayoutPreference.auto.layout(fits: true) == .sideBySide)
    #expect(DiffLayoutPreference.auto.layout(fits: false) == .inline)
    #expect(DiffLayoutPreference.sideBySide.layout(fits: false) == .sideBySide)
    #expect(DiffLayoutPreference.inline.layout(fits: true) == .inline)
}

@Test func theSessionCardsAreTheHostsThenTheCacheThenNormal() throws {
    let suite = "piton.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let layout = LayoutPreferences(defaults: defaults)

    #expect(layout.sessionCards(nil) == .normal)
    let compact = try state(width: .null, cards: .string("compact"))
    #expect(layout.sessionCards(compact) == .compact)
    layout.cache(compact)
    #expect(layout.sessionCards(nil) == .compact)

    let unset = try state(width: .null)
    #expect(layout.sessionCards(unset) == .normal)
    layout.cache(unset)
    #expect(layout.sessionCards(nil) == .normal)
}
