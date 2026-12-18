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

/// Deleting a default writes `false` in the scope's block; deleting the user's removes it where it is, and a default
/// it had taken comes back.
@Test func deleteTurnsOffOrRemoves() throws {
    let editor = KeymapEditor(file: [], scope: .allDevices)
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
        wire([("command+n", .action("app.start_session_from_tracker"))]),
        wire(["session_list"], [("x", .action("app.stop_session"))]),
    ]
    let mine = try shortcut(file, .startSessionFromTracker, "command+n")
    let removed = try KeymapEditor(file: file, scope: .allDevices).delete(mine, of: .startSessionFromTracker)
    #expect(
        removed == [
            KeymapBlockEdit(
                context: [], device: nil, target: .at(0), changes: [KeymapChange(try seq("command+n"), nil)])
        ])
    #expect(
        Keymap(file: apply(removed, to: file), device: .mac).resolve(try seq("command+n"), on: [.app])
            == .action(.startSession))
}

/// With This Mac, a `false` for every device can't be removed from there: the Mac's own block takes the change.
@Test func aDeviceScopeWritesItsOwnBlock() throws {
    let file = [wire([("command+u", .action("app.rename_session"))])]
    let mine = try shortcut(file, .renameSession, "command+u")
    let edits = try KeymapEditor(file: file, scope: .device(.mac)).delete(mine, of: .renameSession)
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
    let edits = try KeymapEditor(file: file, scope: .allDevices).reset(changed, of: .startSession)
    let after = apply(edits, to: file)
    let keymap = Keymap(file: after, device: .mac)
    #expect(keymap.resolve(try seq("command+n"), on: [.app]) == .action(.startSession))
    #expect(keymap.resolve(try seq("option+n"), on: [.app]) == .unbound)
    #expect(after[0].bindings.isEmpty, "nothing left to write")
}

/// Recording replaces the old shortcut: a default goes off, the new one runs the action.
@Test func recordReplacesTheOld() throws {
    let old = try shortcut([], .startSession, "command+n")
    let edits = try KeymapEditor(file: [], scope: .allDevices).record(
        try seq("option+n"), for: .startSession, in: .app, replacing: old, choice: nil)
    let keymap = Keymap(file: apply(edits, to: []), device: .mac)
    #expect(keymap.resolve(try seq("option+n"), on: [.app]) == .action(.startSession))
    #expect(keymap.resolve(try seq("command+n"), on: [.app]) == .off)
    #expect(
        KeymapShortcuts(keymap).shortcuts(for: .startSession).map(\.state) == [
            .changed(replacing: try seq("command+n"))
        ])
}

/// Recording a key another action has in the same context, with Replace: the other loses it, this one gets it. With
/// Swap: the other gets the key being replaced.
@Test func recordWithReplaceOrSwap() throws {
    let editor = KeymapEditor(file: [], scope: .allDevices)
    let mine = try shortcut([], .startSessionFromTracker, "control+n")
    let check = Keymap(file: [], device: .mac).check(
        try seq("command+n"), for: .startSessionFromTracker, in: .app, scope: .allDevices)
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
    #expect(replaced.resolve(try seq("control+n"), on: [.app]) == .off)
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
                    try seq("command+n"), for: .renameSession, in: .app, scope: .allDevices)
            else { return nil }
            return places.first
        }())
    let free = KeymapEditor(file: [], scope: .allDevices)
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
    let editor = KeymapEditor(file: added, scope: .allDevices)
    // ⌥R → ⌘N: New Session would get ⌥R, which is free; Swap is fine.
    #expect(editor.canSwap(try seq("command+n"), for: .renameSession, in: .app, replacing: optionR, with: newSession))
    // ⌥R → ⌘N where ⌥R is also Stop Session's in a later block for every device: Swap would make a conflict.
    let clash = added + [wire([("option+r", .action("app.stop_session"))])]
    let clashing = KeymapEditor(file: clash, scope: .allDevices)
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
    let edits = try KeymapEditor(file: file, scope: .allDevices).replace(conflict)
    let keymap = Keymap(file: apply(edits, to: file), device: .mac)
    #expect(keymap.resolve(try seq("command+r"), on: [.app, .conversation]) == .action(.stopSession))
    #expect(KeymapShortcuts(keymap).conflicts.isEmpty)
    // Swap: rename gets stop's default (⇧⌘⌫) in the conversation.
    let swapped = Keymap(
        file: apply(
            try KeymapEditor(file: file, scope: .allDevices).swap(conflict, replaced: try seq("shift+command+delete")),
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
        file: apply(try KeymapEditor(file: file, scope: .allDevices).replace(conflict), to: file), device: .mac)
    #expect(KeymapShortcuts(keymap).conflicts.isEmpty)
    #expect(keymap.resolve(try seq("option+w w"), on: [.app, .conversation]) == .action(.stopSession))
    // While recording: ⌥W W in the window, where ⌥W is Rename's.
    let mine = [wire([("option+w", .action("app.rename_session"))])]
    let check = Keymap(file: mine, device: .mac).check(
        try seq("option+w w"), for: .stopSession, in: .app, scope: .allDevices)
    guard case .conflicts(let places, _) = check else {
        Issue.record("\(check)")
        return
    }
    let recorded = Keymap(
        file: apply(
            try KeymapEditor(file: mine, scope: .allDevices).record(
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
    let edits = try KeymapEditor(file: [], scope: .allDevices).delete(folder, of: .toggleFolder)
    #expect(edits.first?.changes == [KeymapChange(try seq("return"), .perKind([.folder: .off]))])
    let keymap = Keymap(file: apply(edits, to: []), device: .mac)
    let path = KeymapContext.projectPicker.path
    #expect(keymap.resolve(try seq("return"), on: path, kind: .folder) == .off)
    #expect(keymap.resolve(try seq("return"), on: path, kind: .project) == .action(.chooseProject))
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
