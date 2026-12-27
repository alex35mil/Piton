import Foundation
import Testing

@testable import PitonKit

private func seq(_ text: String) throws -> KeySequence { try KeySequence(parsing: text) }

private func states(_ shortcuts: KeymapShortcuts, _ action: AppAction) -> [String] {
    shortcuts.shortcuts(for: action).map { shortcut in
        let state: String =
            switch shortcut.state {
            case .untouched: "untouched"
            case .turnedOff: "off"
            case .added: "added"
            case .changed(let replacing): "changed from \(replacing)"
            }
        return "\(shortcut.sequence) \(state)"
    }
}

/// Worked out ahead for the page, the shortcuts are the same.
@Test func listedShortcutsAreTheSame() {
    let file = [wire([("command+n", .off), ("option+n", .action("app.start_session"))])]
    let shortcuts = KeymapShortcuts(Keymap(file: file, device: .mac))
    let listed = shortcuts.listed()
    for action in AppAction.builtIn { #expect(listed.shortcuts(for: action) == shortcuts.shortcuts(for: action)) }
}

/// Each shortcut's state against the defaults: untouched, turned off (by `false`, or taken by another action in the
/// same context), added, or changed from a default the action no longer has (paired in order).
@Test func shortcutStatesFollowTheDefaults() throws {
    let none = KeymapShortcuts(Keymap(file: [], device: .mac))
    #expect(states(none, .startSession) == ["command+n untouched"])
    #expect(states(none, .refreshCredentials).isEmpty)
    // Turned off by `false`.
    let off = KeymapShortcuts(Keymap(file: [wire([("command+n", .off)])], device: .mac))
    #expect(states(off, .startSession) == ["command+n off"])
    let reset = try #require(off.shortcuts(for: .startSession).first)
    #expect(reset.rowAction(alternate: false) == .reset(try seq("command+n")))
    // Changed: another key in the same context, without the default.
    let changed = KeymapShortcuts(Keymap(file: [wire([("option+n", .action("app.start_session"))])], device: .mac))
    #expect(states(changed, .startSession) == ["option+n changed from command+n"])
    let shortcut = try #require(changed.shortcuts(for: .startSession).first)
    #expect(shortcut.rowAction(alternate: false) == .reset(try seq("command+n")))
    #expect(shortcut.rowAction(alternate: true) == .delete)
    // Added beside the default, which the file lists.
    let added = KeymapShortcuts(
        Keymap(
            file: [wire([("command+n", .action("app.start_session")), ("option+n", .action("app.start_session"))])],
            device: .mac))
    #expect(states(added, .startSession) == ["command+n untouched", "option+n added"])
    // Taken by another action in the same context: turned off on its own row, the other one's added; not a conflict.
    let taken = KeymapShortcuts(
        Keymap(file: [wire([("command+n", .action("app.start_session_from_tracker"))])], device: .mac))
    #expect(states(taken, .startSession) == ["command+n off"])
    #expect(taken.takenBy(.startSession, try seq("command+n"), at: .app) == .startSessionFromTracker)
    #expect(states(taken, .startSessionFromTracker) == ["command+n changed from control+n"])
    #expect(taken.conflicts.isEmpty)
    // Deeper contexts are the action's too.
    let deeper = KeymapShortcuts(
        Keymap(file: [wire(["session_list"], [("x", .action("app.stop_session"))])], device: .mac))
    #expect(
        deeper.shortcuts(for: .stopSession).map { "\($0.sequence) \($0.context)" } == [
            "shift+command+delete app", "x sessionList",
        ])
}

/// Two user blocks at one context and device level putting one key on different actions conflict; the later wins. A
/// prefix pair conflicts too. Neither a device's binding over a broader one nor shadowing does.
@Test func conflictsAreSameContextOrPrefix() throws {
    let file = [
        wire(["conversation"], [("command+r", .action("app.rename_session"))]),
        wire(["conversation"], [("command+r", .action("app.stop_session"))]),
    ]
    let same = KeymapShortcuts(Keymap(file: file, device: .mac))
    #expect(same.conflicts.count == 1)
    let conflict = try #require(same.conflicts.first)
    #expect(conflict.kind == .sameContext)
    #expect(conflict.kept.action == .stopSession && conflict.kept.block == 1)
    #expect(conflict.other.action == .renameSession && conflict.other.block == 0)
    #expect(same.conflicts(of: .renameSession, try seq("command+r"), at: .conversation).count == 1)
    // A device's block over one for every device: not a conflict.
    let device = KeymapShortcuts(
        Keymap(
            file: [
                wire([("command+u", .action("app.rename_session"))]),
                wire(device: "mac", [("command+u", .action("app.stop_session"))]),
            ], device: .mac))
    #expect(device.conflicts.isEmpty)
    // A prefix pair.
    let prefix = KeymapShortcuts(
        Keymap(
            file: [wire([("command+u", .action("app.start_session")), ("command+u u", .action("app.stop_session"))])],
            device: .mac))
    #expect(prefix.conflicts.map(\.kind) == [.prefix])
    #expect(prefix.conflicts.first?.kept.action == .stopSession)
}

/// A binding in a context over another action's key outside it is shadowing: noted on both, never a conflict.
@Test func shadowingIsNotedNotFlagged() throws {
    // ⌘J attaches images in the prompt box; outside it, it opens the floating chat (a default).
    let keymap = Keymap(file: [wire(["prompt"], [("command+j", .action("prompt.attach_images"))])], device: .mac)
    let shortcuts = KeymapShortcuts(keymap)
    #expect(shortcuts.conflicts.isEmpty)
    let shadows = shortcuts.shadows(of: .attachImages, try seq("command+j"), at: .prompt)
    #expect(shadows.count == 1)
    #expect(shadows.first?.outer.action == .openFloatingChat)
    let outer = shortcuts.shadows(of: .openFloatingChat, try seq("command+j"), at: .app)
    #expect(outer.first?.inner.action == .attachImages)
    let inBox: [KeymapContext] = [.app, .conversation, .prompt]
    let issues = keymap.resolved(on: inBox).flatMap(\.issues)
    #expect(issues.allSatisfy { $0.keepsBinding })
    // The defaults' own: a picker's ⌘K over the window's.
    let defaults = KeymapShortcuts(Keymap(file: [], device: .mac))
    let picker = defaults.shadows(of: .showPickerActions, try seq("command+k"), at: .picker)
    #expect(picker.first?.outer.action == .showSessionActions)
}

/// Sequences that start the same way in different contexts are shadowing too: the deeper one runs there, the outer one
/// everywhere else.
@Test func aSequenceOverAnotherContextsKeyIsShadowing() throws {
    // ⇧⌘K shows the menu in pickers (a default); a sequence it starts, in the window.
    let outer = Keymap(file: [wire([("shift+command+k a", .action("app.stop_session"))])], device: .mac)
    let shortcuts = KeymapShortcuts(outer)
    #expect(shortcuts.conflicts.isEmpty)
    let shadow = try #require(shortcuts.shadows(of: .stopSession, try seq("shift+command+k a"), at: .app).first)
    #expect(shadow.inner.action == .showPickerMenu && shadow.inner.context == .picker)
    #expect(shortcuts.shadows(of: .showPickerMenu, try seq("shift+command+k"), at: .picker) == [shadow])
    #expect(shortcuts.shortcuts(for: .stopSession).allSatisfy { $0.issues.isEmpty })
    #expect(outer.resolve(try seq("shift+command+k a"), on: [.app]) == .action(.stopSession))
    #expect(outer.resolve(try seq("shift+command+k"), on: [.app, .picker]) == .action(.showPickerMenu))
    // The other way round: a sequence in the session list over the window's ⌘N.
    let inner = KeymapShortcuts(
        Keymap(file: [wire(["session_list"], [("command+n x", .action("app.stop_session"))])], device: .mac))
    #expect(inner.conflicts.isEmpty)
    #expect(
        inner.shadows(of: .stopSession, try seq("command+n x"), at: .sessionList).map(\.outer.action) == [.startSession]
    )
}

/// No two defaults conflict, on any device.
@Test func theDefaultsHaveNoConflicts() {
    for device in ClientDevice.allCases {
        #expect(KeymapShortcuts(Keymap(file: [], device: device)).conflicts.isEmpty, "\(device)")
    }
}
