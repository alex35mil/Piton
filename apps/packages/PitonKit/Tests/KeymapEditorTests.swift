import Foundation
import Testing

@testable import PitonKit

private func seq(_ text: String) throws -> KeySequence { try KeySequence(parsing: text) }

/// The file after `edits`, as the daemon applies them: each to the last block with its context and device (appended
/// when there's none) or to the block at its index.
private func apply(_ edits: [KeymapBlockEdit], to file: [KeymapBlockWire]) -> [KeymapBlockWire] {
    var blocks = file
    for edit in edits {
        let context = edit.context.map(\.rawValue)
        let index: Int
        switch edit.target {
        case .at(let at): index = at
        case .last:
            if let found = blocks.indices.last(where: {
                blocks[$0].context == context && blocks[$0].device == edit.device?.rawValue
            }) {
                index = found
            } else {
                blocks.append(KeymapBlockWire(context: context, device: edit.device?.rawValue, bindings: []))
                index = blocks.count - 1
            }
        }
        var bindings = blocks[index].bindings
        for change in edit.changes {
            bindings.removeAll { (try? KeySequence(parsing: $0.0)) == change.sequence }
            guard let value = change.value else { continue }
            let wire: KeymapBlockWire.BindingWire =
                switch value {
                case .every(.off): .off
                case .every(.action(let action)): .action(action.rawValue)
                case .perKind(let kinds):
                    .perKind(
                        Dictionary(
                            uniqueKeysWithValues: kinds.map { kind, action in
                                let wire: KeymapBlockWire.ActionWire =
                                    switch action {
                                    case .off: .off
                                    case .action(let action): .action(action.rawValue)
                                    }
                                return (kind.rawValue, wire)
                            }))
                }
            bindings.append((change.sequence.description, wire))
        }
        blocks[index] = KeymapBlockWire(
            context: blocks[index].context, device: blocks[index].device, bindings: bindings)
    }
    return blocks
}

private func shortcut(_ file: [KeymapBlockWire], _ action: AppAction, _ sequence: String, device: ClientDevice = .mac)
    throws -> KeymapShortcut
{
    let wanted = try seq(sequence)
    return try #require(
        KeymapShortcuts(Keymap(file: file, device: device)).shortcuts(for: action).first { $0.sequence == wanted })
}

/// The file's bindings, one per line: `[device] context key = value`.
private func lines(_ file: [KeymapBlockWire]) -> [String] {
    file.flatMap { block in
        block.bindings.map { key, value in
            let written: String =
                switch value {
                case .off: "false"
                case .action(let name): name
                case .perKind(let kinds):
                    kinds.sorted { $0.key < $1.key }.map { kind, action in
                        switch action {
                        case .off: "\(kind): false"
                        case .action(let name): "\(kind): \(name)"
                        }
                    }.joined(separator: ", ")
                }
            return ((block.device.map { ["[\($0)]"] } ?? []) + block.context.suffix(1) + ["\(key) = \(written)"])
                .joined(separator: " ")
        }
    }
}

/// The keys an action has at its context on `device`.
private func keys(_ file: [KeymapBlockWire], _ action: AppAction, _ device: ClientDevice) -> [String] {
    KeymapShortcuts(Keymap(file: file, device: device)).shortcuts(for: action)
        .filter { $0.binding != nil }.map(\.sequence.description).sorted()
}

/// Records `key` for `action` at its context: in place of `old`, or added.
private func record(
    _ key: String, for action: AppAction, replacing old: String? = nil, in file: [KeymapBlockWire],
    scope: KeymapScope = .allDevices, _ choice: ConflictAnswer? = nil
) throws -> [KeymapBlockWire] {
    let editor = KeymapEditor(file: file, scope: scope, device: .mac)
    let shortcut = try old.map { try shortcut(file, action, $0) }
    var resolution: KeymapConflictChoice?
    switch (editor.check(try seq(key), for: action, in: action.context, replacing: shortcut), choice) {
    case (.ok, nil): break
    case (.conflicts(let places, _), .replace): resolution = .replace(places)
    case (.conflicts(let places, _), .swap): resolution = .swap(places[0])
    case (let check, _): Issue.record("\(check)")
    }
    return apply(
        try editor.record(
            try seq(key), for: action, in: action.context, replacing: shortcut, choice: resolution), to: file)
}

private enum ConflictAnswer { case replace, swap }

private func delete(
    _ key: String, of action: AppAction, in file: [KeymapBlockWire], scope: KeymapScope = .allDevices
) throws -> [KeymapBlockWire] {
    apply(
        try KeymapEditor(file: file, scope: scope, device: .mac).delete(try shortcut(file, action, key), of: action),
        to: file)
}

private func reset(
    _ key: String, of action: AppAction, in file: [KeymapBlockWire], scope: KeymapScope = .allDevices
) throws -> [KeymapBlockWire] {
    apply(
        try KeymapEditor(file: file, scope: scope, device: .mac).reset(try shortcut(file, action, key), of: action),
        to: file)
}

/// Changing, adding, deleting, and resetting write only the keys the user has, in every device's block or one's.
@Test func editsWriteTheFewestLines() throws {
    let up = "conversation.scroll_lines_up"
    for (scope, prefix) in [(KeymapScope.allDevices, ""), (.device(.mac), "[mac] ")] {
        let changed = try record(
            "control+up", for: .scrollLinesUp, replacing: "option+command+up", in: [], scope: scope)
        #expect(lines(changed) == ["\(prefix)conversation control+up = \(up)"])
        let both = try record("control+up", for: .scrollLinesUp, in: [], scope: scope)
        #expect(
            lines(both).sorted() == [
                "\(prefix)conversation control+up = \(up)", "\(prefix)conversation option+command+up = \(up)",
            ])
        #expect(lines(try delete("control+up", of: .scrollLinesUp, in: both, scope: scope)).isEmpty)
        #expect(
            lines(try delete("option+command+up", of: .scrollLinesUp, in: both, scope: scope))
                == ["\(prefix)conversation control+up = \(up)"])
        let off = try delete("option+command+up", of: .scrollLinesUp, in: [], scope: scope)
        #expect(lines(off) == ["\(prefix)conversation option+command+up = false"])
        #expect(lines(try reset("option+command+up", of: .scrollLinesUp, in: off, scope: scope)).isEmpty)
        #expect(lines(try reset("control+up", of: .scrollLinesUp, in: changed, scope: scope)).isEmpty)
        #expect(
            lines(try delete("control+up", of: .scrollLinesUp, in: changed, scope: scope))
                == ["\(prefix)conversation option+command+up = false"])
        // A key added after the default was turned off: the `false` isn't needed any more.
        #expect(
            lines(try record("control+up", for: .scrollLinesUp, in: off, scope: scope))
                == ["\(prefix)conversation control+up = \(up)"])
        // The iPad has what every device has.
        #expect(
            keys(changed, .scrollLinesUp, .ipad) == [scope == .allDevices ? "control+up" : "option+command+up"])
        // Reset with another key of the user's lists the default beside it (⌃K is the first, so the one changed).
        let two = try record("control+k", for: .scrollLinesUp, in: changed, scope: scope)
        #expect(
            lines(try reset("control+k", of: .scrollLinesUp, in: two, scope: scope)).sorted() == [
                "\(prefix)conversation control+up = \(up)", "\(prefix)conversation option+command+up = \(up)",
            ])
    }
}

/// A default the user listed by hand is a default: nothing to reset, and the line stays until its action is edited, going
/// when the action is back to its defaults.
@Test func aListedDefaultIsADefault() throws {
    let start = "app.start_session"
    let file = [wire([("command+n", .action(start))])]
    #expect(try shortcut(file, .startSession, "command+n").state == .untouched)
    let other = try record("option+r", for: .renameSession, replacing: "control+command+r", in: file)
    #expect(lines(other).contains("command+n = \(start)"))
    let added = try record("option+n", for: .startSession, in: file)
    #expect(lines(added).sorted() == ["command+n = \(start)", "option+n = \(start)"])
    #expect(lines(try delete("option+n", of: .startSession, in: added)).isEmpty)
    #expect(lines(try delete("command+n", of: .startSession, in: file)) == ["command+n = false"])
}

/// An action with two defaults: changing one lists the other, deleting one turns only it off.
@Test func anActionWithTwoDefaultsKeepsTheOther() throws {
    let next = "tracker_picker.select_next_tab"
    let changed = try record("control+right", for: .selectNextTab, replacing: "right", in: [])
    #expect(
        lines(changed).sorted() == [
            "tracker_picker control+right = \(next)", "tracker_picker tab = \(next)",
        ])
    #expect(lines(try delete("right", of: .selectNextTab, in: [])) == ["tracker_picker right = false"])
}

/// A row kind's default moves alone: one line, and projects keep ↩.
@Test func aKindsDefaultMovesInOneLine() throws {
    let moved = try record("control+o", for: .toggleFolder, replacing: "return", in: [])
    #expect(lines(moved) == ["project_picker control+o = project_picker.toggle_folder"])
    #expect(keys(moved, .chooseProject, .mac) == ["return"])
    #expect(lines(try reset("control+o", of: .toggleFolder, in: moved)).isEmpty)
    // Today's file, with `false` for the kind: the edit drops it.
    let old = [
        wire(
            ["picker", "project_picker"],
            [("return", .perKind(["folder": .off])), ("control+o", .action("project_picker.toggle_folder"))])
    ]
    #expect(
        lines(try record("control+l", for: .toggleFolder, replacing: "control+o", in: old))
            == ["project_picker control+l = project_picker.toggle_folder"])
}

/// Swap and Replace on one key write only the new keys; Replace on a key that starts another turns it off.
@Test func swapAndReplaceWriteOnlyTheNewKeys() throws {
    let (start, tracker) = ("app.start_session", "app.start_session_from_tracker")
    let swapped = try record("command+n", for: .startSessionFromTracker, replacing: "control+n", in: [], .swap)
    #expect(lines(swapped).sorted() == ["command+n = \(tracker)", "control+n = \(start)"])
    // Swapped back: nothing left to write.
    #expect(
        lines(try record("control+n", for: .startSessionFromTracker, replacing: "command+n", in: swapped, .swap))
            .isEmpty)
    let replaced = try record("command+n", for: .startSessionFromTracker, replacing: "control+n", in: [], .replace)
    #expect(lines(replaced) == ["command+n = \(tracker)"])
    #expect(keys(replaced, .startSession, .mac).isEmpty)
    // Added with +: the default is listed.
    #expect(
        lines(try record("command+n", for: .startSessionFromTracker, in: [], .replace)).sorted() == [
            "command+n = \(tracker)", "control+n = \(tracker)",
        ])
    // Taking a key the user gave the other action brings its default back.
    let mine = [wire([("option+n", .action(start))])]
    let taken = try record("option+n", for: .startSessionFromTracker, replacing: "control+n", in: mine, .replace)
    #expect(lines(taken) == ["option+n = \(tracker)"])
    #expect(keys(taken, .startSession, .mac) == ["command+n"])
    // Next Tab loses ⇥ and keeps →.
    let tab = try record("tab", for: .openTrackerPromptInNewWorker, in: [], .replace)
    #expect(keys(tab, .selectNextTab, .mac) == ["right"])
    #expect(lines(tab) == ["tracker_picker tab = tracker_picker.open_prompt_in_new_worker"])
    // A sequence that starts with another action's key in the same context is asked about.
    let prefix = try record("command+n x", for: .stopSession, replacing: "shift+command+delete", in: [], .replace)
    #expect(lines(prefix).sorted() == ["command+n = false", "command+n x = app.stop_session"])
}

/// ⌃↑ for every device and ⌃K for the Mac, edited on the Mac with All Devices: the key shown is the Mac's, so only its
/// list changes; + adds to both.
@Test func allDevicesEditsKeepWhatSettingsDoesNotShow() throws {
    let up = KeymapBlockWire.BindingWire.action("conversation.scroll_lines_up")
    let file = [
        wire(["conversation"], [("control+up", up)]), wire(["conversation"], device: "mac", [("control+k", up)]),
    ]
    func check(_ edited: [KeymapBlockWire], mac: [String], others: [String]) {
        #expect(keys(edited, .scrollLinesUp, .mac) == mac)
        #expect(keys(edited, .scrollLinesUp, .iphone) == others)
        #expect(keys(edited, .scrollLinesUp, .ipad) == others)
    }
    check(
        try record("control+l", for: .scrollLinesUp, replacing: "control+k", in: file), mac: ["control+l"],
        others: ["control+up"])
    check(try delete("control+k", of: .scrollLinesUp, in: file), mac: ["control+up"], others: ["control+up"])
    check(try reset("control+k", of: .scrollLinesUp, in: file), mac: ["option+command+up"], others: ["control+up"])
    check(
        try record("control+l", for: .scrollLinesUp, in: file), mac: ["control+k", "control+l"],
        others: ["control+l", "control+up"])
    // Replace and Swap take Scroll Down's key on the Mac only.
    let replaced = try record("option+command+down", for: .scrollLinesUp, replacing: "control+k", in: file, .replace)
    check(replaced, mac: ["option+command+down"], others: ["control+up"])
    #expect(keys(replaced, .scrollLinesDown, .mac).isEmpty)
    #expect(keys(replaced, .scrollLinesDown, .ipad) == ["option+command+down"])
    #expect(!lines(replaced).contains { $0.hasSuffix("false") })
    let swapped = try record("option+command+down", for: .scrollLinesUp, replacing: "control+k", in: file, .swap)
    check(swapped, mac: ["option+command+down"], others: ["control+up"])
    #expect(keys(swapped, .scrollLinesDown, .mac) == ["control+k"])
    #expect(keys(swapped, .scrollLinesDown, .iphone) == ["option+command+down"])
}

/// With All Devices, Replace and Swap take a key another device's own block has, and leave that action's keys alone on
/// a device whose own list keeps the edit away.
@Test func aClashInAnotherDevicesBlockIsResolvedThere() throws {
    let stop = KeymapBlockWire.BindingWire.action("app.stop_session")
    for key in ["option+r", "option+r x"] {
        let file = [wire(device: "ipad", [(key, stop)])]
        let replaced = try record("option+r", for: .renameSession, replacing: "control+command+r", in: file, .replace)
        let swapped = try record("option+r", for: .renameSession, replacing: "control+command+r", in: file, .swap)
        for device in ClientDevice.allCases {
            #expect(keys(replaced, .renameSession, device) == ["option+r"], "\(key) \(device)")
            #expect(keys(swapped, .renameSession, device) == ["option+r"], "\(key) \(device)")
        }
        #expect(keys(replaced, .stopSession, .ipad) == ["shift+command+delete"], "\(key)")
        #expect(keys(swapped, .stopSession, .ipad) == ["control+command+r"], "\(key)")
        for edited in [replaced, swapped] {
            #expect(KeymapShortcuts(Keymap(file: edited, device: .ipad)).conflicts.isEmpty)
        }
    }
    // The iPad has its own Rename Session, so the edit doesn't reach it: Stop Session keeps ⌥R there.
    let file = [
        wire([("option+r", stop)]), wire(device: "ipad", [("option+u", .action("app.rename_session"))]),
    ]
    let replaced = try record("option+r", for: .renameSession, replacing: "control+command+r", in: file, .replace)
    #expect(keys(replaced, .stopSession, .mac) == ["shift+command+delete"])
    #expect(keys(replaced, .stopSession, .ipad) == ["option+r"])
    #expect(keys(replaced, .renameSession, .ipad) == ["option+u"])
}

/// A line that can't work where it is (→ on an action that doesn't give it back) is no list, but it's still the user's:
/// deleted in its own block with All Devices, and kept by an edit of the action's other keys.
@Test func aLineThatCannotRunIsEditedWhereItIs() throws {
    let page = "tracker_picker.open_item_page"
    let file = [wire(["picker", "tracker_picker"], device: "mac", [("right", .action(page))])]
    #expect(lines(try delete("right", of: .openItemPage, in: file)).isEmpty)
    let added = try record("control+k", for: .openItemPage, in: file, scope: .device(.mac))
    #expect(
        lines(added).sorted() == [
            "[mac] tracker_picker control+k = \(page)", "[mac] tracker_picker right = \(page)",
        ])
}

/// ⇥ on new items is the user's Start Session: on started ones it's still Next Tab, whose edits touch only those rows,
/// and are refused when they'd need both on one line.
@Test func aPageKeyTakenOnOneKindKeepsItsOtherRows() throws {
    let start = "tracker_picker.start_item_session"
    let file = [wire(["picker", "tracker_picker"], [("tab", .action(start)), ("return", .action(start))])]
    #expect(keys(file, .selectNextTab, .mac) == ["right", "tab"])
    let deleted = try delete("tab", of: .selectNextTab, in: file)
    #expect(
        lines(deleted).sorted() == [
            "tracker_picker return = \(start)", "tracker_picker tab = new: \(start), started: false",
        ])
    #expect(keys(deleted, .selectNextTab, .mac) == ["right"])
    #expect(throws: KeymapEditError.notHeld(try seq("tab"), .trackerPicker, .mac)) {
        _ = try record("control+k", for: .selectNextTab, in: file)
    }
    // Taken on every kind, it isn't Next Tab's any more.
    #expect(keys(deleted, .selectNextTab, .ipad) == ["right"])
}

/// Deleting a default writes `false` in the scope's block; deleting the user's removes it where it is, and a default
/// it had taken comes back.
@Test func deleteTurnsOffOrRemoves() throws {
    let editor = KeymapEditor(file: [], scope: .allDevices, device: .mac)
    let edits = try editor.delete(try shortcut([], .startSession, "command+n"), of: .startSession)
    #expect(
        edits == [
            KeymapBlockEdit(
                context: [], device: nil, target: .last, changes: [KeymapChange(try seq("command+n"), .every(.off))])
        ])
    let after = apply(edits, to: [])
    #expect(Keymap(file: after, device: .ipad).resolve(try seq("command+n"), on: [.app]) == .off)
    // The user's, in their own block: removed there (by index), nothing else written.
    let file = [
        wire([
            ("command+n", .action("app.start_session_from_tracker")),
            ("control+n", .action("app.start_session_from_tracker")),
        ]),
        wire(["session_list"], [("x", .action("app.stop_session"))]),
    ]
    let mine = try shortcut(file, .startSessionFromTracker, "command+n")
    let removed = try KeymapEditor(file: file, scope: .allDevices, device: .mac).delete(
        mine, of: .startSessionFromTracker)
    #expect(
        removed == [
            KeymapBlockEdit(
                context: [], device: nil, target: .at(0),
                changes: [KeymapChange(try seq("command+n"), nil), KeymapChange(try seq("control+n"), nil)])
        ])
    #expect(
        Keymap(file: apply(removed, to: file), device: .mac).resolve(try seq("command+n"), on: [.app])
            == .action(.startSession))
}

/// With This Mac, a `false` for every device can't be removed from there: the Mac's own block takes the change.
@Test func aDeviceScopeWritesItsOwnBlock() throws {
    let file = [wire([("command+u", .action("app.rename_session"))])]
    let mine = try shortcut(file, .renameSession, "command+u")
    let edits = try KeymapEditor(file: file, scope: .device(.mac), device: .mac).delete(mine, of: .renameSession)
    #expect(edits.count == 1)
    #expect(edits[0].device == .mac && edits[0].target == .last)
    #expect(edits[0].changes == [KeymapChange(try seq("command+u"), .every(.off))])
    let after = apply(edits, to: file)
    #expect(Keymap(file: after, device: .mac).resolve(try seq("command+u"), on: [.app]) == .off)
    #expect(Keymap(file: after, device: .ipad).resolve(try seq("command+u"), on: [.app]) == .action(.renameSession))
}

/// Reset puts the default back: a turned-off one runs again; a changed one's shortcut goes.
@Test func resetBringsTheDefaultBack() throws {
    let file = [wire([("command+n", .off), ("option+n", .action("app.start_session"))])]
    let changed = try shortcut(file, .startSession, "option+n")
    let edits = try KeymapEditor(file: file, scope: .allDevices, device: .mac).reset(changed, of: .startSession)
    let after = apply(edits, to: file)
    let keymap = Keymap(file: after, device: .mac)
    #expect(keymap.resolve(try seq("command+n"), on: [.app]) == .action(.startSession))
    #expect(keymap.resolve(try seq("option+n"), on: [.app]) == .unbound)
    #expect(after[0].bindings.isEmpty, "nothing left to write")
}

/// Recording replaces the old shortcut: the new one runs the action, and the default's key goes on to the menus.
@Test func recordReplacesTheOld() throws {
    let old = try shortcut([], .startSession, "command+n")
    let edits = try KeymapEditor(file: [], scope: .allDevices, device: .mac).record(
        try seq("option+n"), for: .startSession, in: .app, replacing: old, choice: nil)
    let keymap = Keymap(file: apply(edits, to: []), device: .mac)
    #expect(keymap.resolve(try seq("option+n"), on: [.app]) == .action(.startSession))
    #expect(keymap.resolve(try seq("command+n"), on: [.app]) == .unbound)
    #expect(
        KeymapShortcuts(keymap).shortcuts(for: .startSession).map(\.state) == [
            .changed(replacing: try seq("command+n"))
        ])
}

/// Recording a key another action has in the same context, with Replace: the other loses it, this one gets it. With
/// Swap: the other gets the key being replaced.
@Test func recordWithReplaceOrSwap() throws {
    let editor = KeymapEditor(file: [], scope: .allDevices, device: .mac)
    let mine = try shortcut([], .startSessionFromTracker, "control+n")
    let check = Keymap(file: [], device: .mac).check(
        try seq("command+n"), for: .startSessionFromTracker, in: .app, on: ClientDevice.allCases)
    guard case .conflicts(let places, _) = check, let other = places.first else {
        Issue.record("\(check)")
        return
    }
    #expect(other.action == .startSession)
    let replaced = Keymap(
        file: apply(
            try editor.record(
                try seq("command+n"), for: .startSessionFromTracker, in: .app, replacing: mine, choice: .replace(places)
            ),
            to: []), device: .mac)
    #expect(replaced.resolve(try seq("command+n"), on: [.app]) == .action(.startSessionFromTracker))
    #expect(replaced.resolve(try seq("control+n"), on: [.app]) == .unbound)
    #expect(KeymapShortcuts(replaced).conflicts.isEmpty)
    let swapped = Keymap(
        file: apply(
            try editor.record(
                try seq("command+n"), for: .startSessionFromTracker, in: .app, replacing: mine, choice: .swap(other)),
            to: []), device: .mac)
    #expect(swapped.resolve(try seq("command+n"), on: [.app]) == .action(.startSessionFromTracker))
    #expect(swapped.resolve(try seq("control+n"), on: [.app]) == .action(.startSession))
}

/// Swap is offered only when the other action takes the shortcut being replaced with no new conflict.
@Test func swapOnlyWhenTheOldKeyIsFree() throws {
    // Rename Session ⌃⌘R → ⌘N: New Session would get ⌃⌘R, free in the window.
    let rename = try shortcut([], .renameSession, "control+command+r")
    let newSession = try #require(
        { () -> KeymapPlace? in
            guard
                case .conflicts(let places, _) = Keymap(file: [], device: .mac).check(
                    try seq("command+n"), for: .renameSession, in: .app, on: ClientDevice.allCases)
            else { return nil }
            return places.first
        }())
    let free = KeymapEditor(file: [], scope: .allDevices, device: .mac)
    #expect(free.canSwap(try seq("command+n"), for: .renameSession, in: .app, replacing: rename, with: newSession))
    // Another action has ⌃⌘R in the window too (Stop Session, the user's): no Swap, and the plan refuses one.
    let taken = [wire([("control+command+r", .action("app.stop_session"))])]
    let stillRename = try #require(
        KeymapShortcuts(Keymap(file: taken, device: .mac)).shortcuts(for: .renameSession).first)
    #expect(stillRename.binding == nil, "Stop Session took ⌃⌘R")
    let added = [
        wire([("control+command+r", .action("app.stop_session")), ("option+r", .action("app.rename_session"))])
    ]
    let optionR = try shortcut(added, .renameSession, "option+r")
    let editor = KeymapEditor(file: added, scope: .allDevices, device: .mac)
    // ⌥R → ⌘N: New Session would get ⌥R, which is free; Swap is fine.
    #expect(editor.canSwap(try seq("command+n"), for: .renameSession, in: .app, replacing: optionR, with: newSession))
    // ⌥R → ⌘N where ⌥R is also Stop Session's in a later block for every device: Swap would make a conflict.
    let clash = added + [wire([("option+r", .action("app.stop_session"))])]
    let clashing = KeymapEditor(file: clash, scope: .allDevices, device: .mac)
    let renameOptionR = KeymapShortcut(
        sequence: try seq("option+r"), context: .app, state: .added, binding: optionR.binding, issues: [])
    #expect(
        !clashing.canSwap(
            try seq("command+n"), for: .renameSession, in: .app, replacing: renameOptionR, with: newSession))
}

/// Replace on a hand-written conflict in one context keeps the kept action's binding; Swap also gives the other one
/// the kept shortcut's default.
@Test func replaceKeepsTheKeptBinding() throws {
    let file = [
        wire(["conversation"], [("command+r", .action("app.rename_session"))]),
        wire(["conversation"], [("command+r", .action("app.stop_session"))]),
    ]
    let conflict = try #require(KeymapShortcuts(Keymap(file: file, device: .mac)).conflicts.first)
    let edits = try KeymapEditor(file: file, scope: .allDevices, device: .mac).replace(conflict)
    let keymap = Keymap(file: apply(edits, to: file), device: .mac)
    #expect(keymap.resolve(try seq("command+r"), on: [.app, .conversation]) == .action(.stopSession))
    #expect(KeymapShortcuts(keymap).conflicts.isEmpty)
    // Swap: rename gets stop's default (⇧⌘⌫) in the conversation.
    let swapped = Keymap(
        file: apply(
            try KeymapEditor(file: file, scope: .allDevices, device: .mac).swap(
                conflict, replaced: try seq("shift+command+delete")),
            to: file),
        device: .mac)
    #expect(swapped.resolve(try seq("command+r"), on: [.app, .conversation]) == .action(.stopSession))
    #expect(swapped.resolve(try seq("shift+command+delete"), on: [.app, .conversation]) == .action(.renameSession))
}

/// Replace on a prefix conflict in one context clears the other sequence.
@Test func replaceClearsAPrefix() throws {
    let file = [
        wire(["conversation"], [("option+w", .action("app.rename_session"))]),
        wire(["conversation"], [("option+w w", .action("app.stop_session"))]),
    ]
    let conflict = try #require(KeymapShortcuts(Keymap(file: file, device: .mac)).conflicts.first)
    #expect(conflict.kind == .prefix && conflict.kept.action == .stopSession)
    let keymap = Keymap(
        file: apply(try KeymapEditor(file: file, scope: .allDevices, device: .mac).replace(conflict), to: file),
        device: .mac)
    #expect(KeymapShortcuts(keymap).conflicts.isEmpty)
    #expect(keymap.resolve(try seq("option+w w"), on: [.app, .conversation]) == .action(.stopSession))
    // While recording: ⌥W W in the window, where ⌥W is Rename's.
    let mine = [wire([("option+w", .action("app.rename_session"))])]
    let check = Keymap(file: mine, device: .mac).check(
        try seq("option+w w"), for: .stopSession, in: .app, on: ClientDevice.allCases)
    guard case .conflicts(let places, _) = check else {
        Issue.record("\(check)")
        return
    }
    let recorded = Keymap(
        file: apply(
            try KeymapEditor(file: mine, scope: .allDevices, device: .mac).record(
                try seq("option+w w"), for: .stopSession, in: .app, replacing: nil, choice: .replace(places)),
            to: mine), device: .mac)
    #expect(recorded.resolve(try seq("option+w w"), on: [.app]) == .action(.stopSession))
    #expect(KeymapShortcuts(recorded).conflicts.isEmpty)
}

/// A per-kind key keeps the other kinds' entries: turning off folders' ↩ leaves projects' default.
@Test func aKindsChangeKeepsTheOthers() throws {
    let folder = try #require(
        KeymapShortcuts(Keymap(file: [], device: .mac)).shortcuts(for: .toggleFolder).first {
            $0.sequence == (try? seq("return"))
        })
    let edits = try KeymapEditor(file: [], scope: .allDevices, device: .mac).delete(folder, of: .toggleFolder)
    #expect(edits.first?.changes == [KeymapChange(try seq("return"), .perKind([.folder: .off]))])
    let keymap = Keymap(file: apply(edits, to: []), device: .mac)
    let path = KeymapContext.projectPicker.path
    #expect(keymap.resolve(try seq("return"), on: path, kind: .folder) == .off)
    #expect(keymap.resolve(try seq("return"), on: path, kind: .project) == .action(.chooseProject))
}

/// A key, or a sequence that starts with it, over another action's in a context inside is recorded without a question,
/// and the note is known before it's written; in one context it's a conflict.
@Test func aSequenceOverAnotherContextsKeyIsRecorded() throws {
    let editor = KeymapEditor(file: [], scope: .allDevices, device: .mac)
    for text in ["shift+command+k", "shift+command+k a"] {
        let sequence = try seq(text)
        #expect(editor.check(sequence, for: .stopSession, in: .app, replacing: nil) == .ok, "\(text)")
        let shadows = editor.shadows(sequence, for: .stopSession, in: .app, replacing: nil)
        #expect(shadows.map(\.inner.action) == [.showPickerMenu], "\(text)")
        let edits = try editor.record(sequence, for: .stopSession, in: .app, replacing: nil, choice: nil)
        let written = Keymap(file: apply(edits, to: []), device: .mac)
        #expect(written.resolve(sequence, on: [.app]) == .action(.stopSession), "\(text)")
        #expect(
            written.resolve(try seq("shift+command+k"), on: [.app, .picker]) == .action(.showPickerMenu), "\(text)")
        #expect(KeymapShortcuts(written).conflicts.isEmpty, "\(text)")
    }
    // Inside another context, over the window's.
    let inner = try seq("command+n x")
    #expect(editor.check(inner, for: .stopSession, in: .sessionList, replacing: nil) == .ok)
    #expect(
        editor.shadows(inner, for: .stopSession, in: .sessionList, replacing: nil).map(\.outer.action)
            == [.startSession])
    // In the window's own context, ⌘N is asked about.
    guard case .conflicts(let places, _) = editor.check(inner, for: .stopSession, in: .app, replacing: nil) else {
        Issue.record("no conflict")
        return
    }
    #expect(places.map(\.action) == [.startSession])
}

/// Two kinds of row run different actions on one key over the pickers' own: each action has its note.
@Test func eachRowActionOnAKeyHasItsShadowing() throws {
    let key = try seq("command+k")
    let first = try KeymapEditor(file: [], scope: .allDevices, device: .mac)
        .record(key, for: .startItemSession, in: .trackerPicker, replacing: nil, choice: nil)
    let editor = KeymapEditor(file: apply(first, to: []), scope: .allDevices, device: .mac)
    #expect(editor.check(key, for: .switchToItemSession, in: .trackerPicker, replacing: nil) == .ok)
    let shadows = editor.shadows(key, for: .switchToItemSession, in: .trackerPicker, replacing: nil)
    #expect(shadows.map(\.outer.action) == [.showPickerActions])
    let second = try editor.record(key, for: .switchToItemSession, in: .trackerPicker, replacing: nil, choice: nil)
    let shortcuts = KeymapShortcuts(Keymap(file: apply(second, to: editor.file), device: .mac))
    for action in [AppAction.startItemSession, .switchToItemSession] {
        #expect(
            shortcuts.shadows(of: action, key, at: .trackerPicker).map(\.outer.action) == [.showPickerActions],
            "\(action)")
    }
}

/// The request carries every block edit, by index or the last.
@Test func anEditRequestCarriesItsBlocks() throws {
    let request = Request.keyboardEdit([
        KeymapBlockEdit(
            context: [.sessionList], device: .ipad, target: .last,
            changes: [
                KeymapChange(try seq("j"), .action(.selectNextSession)), KeymapChange(try seq("x"), .every(.off)),
                KeymapChange(try seq("k"), nil),
            ]),
        KeymapBlockEdit(
            context: [.picker, .projectPicker], device: nil, target: .at(3),
            changes: [KeymapChange(try seq("return"), .perKind([.project: .action(.chooseProject), .folder: .off]))]),
    ])
    let json = request.json(id: "1")
    #expect(json["type"] == .string("keyboard.edit"))
    let first = try #require(json["edits"]?[0])
    #expect(first["context"] == .array([.string("session_list")]))
    #expect(first["device"] == .string("ipad"))
    #expect(first["block"] == .string("last"))
    #expect(first["changes"]?[2]?["binding"] == .null)
    #expect(first["changes"]?[1]?["binding"] == .bool(false))
    let second = try #require(json["edits"]?[1])
    #expect(second["block"] == .object(["at": .integer(3)]))
    #expect(second["device"] == nil)
    #expect(
        second["changes"]?[0]?["binding"]
            == .object(["project": .string("project_picker.choose_project"), "folder": .bool(false)]))
}
