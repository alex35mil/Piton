import Foundation
import Testing

@testable import PitonKit

private func chord(_ text: String) throws -> KeyChord { try KeyChord(parsing: text) }
private func seq(_ text: String) throws -> KeySequence { try KeySequence(parsing: text) }

private func wire(
    _ context: [String], device: String? = nil, overrides: Bool = false,
    _ bindings: [(String, KeymapBlockWire.BindingWire)]
) -> KeymapBlockWire {
    KeymapBlockWire(context: context, device: device, overrides: overrides, bindings: bindings)
}

/// A window block.
private func wire(
    device: String? = nil, overrides: Bool = false, _ bindings: [(String, KeymapBlockWire.BindingWire)]
) -> KeymapBlockWire {
    wire([], device: device, overrides: overrides, bindings)
}

private let window: [KeymapContext] = [.app]
private let list: [KeymapContext] = [.app, .sessionList]
private let conversation: [KeymapContext] = [.app, .conversation]

/// Every action's name starts with a context it runs in (`AppAction.context` stops on one that doesn't).
@Test func everyActionNameStartsWithItsContext() {
    for action in AppAction.allCases {
        let prefix = String(action.rawValue.prefix { $0 != "." })
        #expect(KeymapContext(rawValue: prefix) != nil, "\(action.rawValue)")
    }
}

/// The names `[keyboard]` takes are the daemon's (fixture written by `fixtures` in cli/src/session/view.rs).
@Test func namesMatchTheDaemon() throws {
    let url = try #require(
        Bundle.module.url(forResource: "keyboard.json", withExtension: nil, subdirectory: "Fixtures"))
    struct Names: Decodable {
        let contexts: [String]
        let rowKinds: [String: [String]]
        let actions: [String]
        let modifiers: [String]
        let keys: [String]

        enum CodingKeys: String, CodingKey {
            case contexts, actions, modifiers, keys
            case rowKinds = "row_kinds"
        }
    }
    let names = try JSONDecoder().decode(Names.self, from: Data(contentsOf: url))
    #expect(names.contexts == KeymapContext.allCases.filter { $0 != .app }.map(\.rawValue))
    let kinds = Dictionary(
        uniqueKeysWithValues: KeymapContext.allCases.filter { !$0.rowKinds.isEmpty }.map {
            ($0.rawValue, $0.rowKinds.map(\.rawValue))
        })
    #expect(names.rowKinds == kinds)
    #expect(names.actions == AppAction.allCases.map(\.rawValue))
    #expect(names.modifiers == Modifier.allCases.map(\.rawValue))
    #expect(names.keys == Key.allCases.map(\.rawValue))
}

@Test func chordsAndSequencesParse() throws {
    #expect(try chord("command+shift+k").description == "shift+command+k")
    #expect(try chord("Command+Shift+K").description == "shift+command+k")
    #expect(try chord("f12").description == "f12")
    #expect(try seq("command+j   u").description == "command+j u")
    #expect(throws: ChordError.empty) { try chord("") }
    #expect(throws: ChordError.unknownName("cmd")) { try chord("cmd+k") }
    #expect(throws: ChordError.repeatedModifier(.command)) { try chord("command+command+k") }
    #expect(throws: ChordError.missingKey) { try chord("shift+command") }
    #expect(throws: ChordError.keyNotLast("k")) { try chord("k+command") }
    #expect(throws: ChordError.emptySequence) { try seq("  ") }
    #expect(try chord("shift+command+delete").display() == "⇧⌘⌫")
    #expect(Key(usCharacter: "{") == .leftBracket)
}

/// The prompt box's keys run inside a box, a live session's (in its conversation) as a new session's, and nowhere else.
@Test func thePromptBoxKeysRunInABox() throws {
    let keymap = Keymap(file: [], device: .mac)
    let inBox: [KeymapContext] = [.app, .conversation, .prompt]
    let resolve = { (path: [KeymapContext], sequence: String) in
        keymap.resolve(try seq(sequence), on: path)
    }
    #expect(try resolve(inBox, "shift+command+m") == .action(.openModels))
    #expect(try resolve(inBox, "shift+command+t") == .unbound, "the direct lists have no default key")
    #expect(keymap.sequences(for: .changeModel, on: inBox).isEmpty)
    #expect(keymap.sequences(for: .changeThinking, on: inBox).isEmpty)
    #expect(try resolve(inBox, "shift+command+a") == .action(.attachImages))
    #expect(try resolve(conversation, "shift+command+m") != .action(.openModels), "not outside the box")
    #expect(KeymapContext.prompt.path == inBox)
}

@Test func checkoutAndRuntimeBelongOnlyToNewSessionPrompts() throws {
    let existing = KeymapContext.forPrompt(.session(1))
    let creating = KeymapContext.forPrompt(NewSession(project: "/p", checkout: .source, runtime: .sandbox).target)
    #expect(existing == .prompt)
    #expect(creating.path == existing.path + [.newSessionPrompt])
    let shortcuts: [(String, AppAction)] = [("shift+command+c", .changeCheckout), ("shift+command+r", .changeRuntime)]
    for device in [ClientDevice.mac, .ipad] {
        let keymap = Keymap(file: [], device: device)
        for (key, action) in shortcuts {
            let sequence = try seq(key)
            #expect(keymap.resolve(sequence, on: existing.path) == .unbound)
            #expect(keymap.resolve(sequence, on: creating.path) == .action(action))
            #expect(keymap.check(sequence, for: action, in: existing, device: nil) == .outsideContext)
        }
        #expect(keymap.resolve(try seq("shift+command+m"), on: creating.path) == .action(.openModels))
    }
}

/// Esc closes the Inspector in its context, and only there; a kind inside it can take Esc in its own block.
@Test func escClosesTheInspector() throws {
    let keymap = Keymap(file: [], device: .mac)
    #expect(keymap.resolve(try seq("escape"), on: KeymapContext.inspector.path) == .action(.closeInspector))
    #expect(keymap.resolve(try seq("escape"), on: conversation) != .action(.closeInspector))
    #expect(KeymapContext.inspector.path == [.app, .inspector])
    #expect(AppAction.closeInspector.context == .inspector)
    // ⌘W is the window menu's on the Mac: a binding may take it over, but the window closes the Inspector before the
    // keymap.
    #expect(ClientDevice.mac.owner(of: try chord("command+w")) == .standard("Close"))
}

@Test func theDaemonsBlocksDecode() throws {
    let url = try #require(Bundle.module.url(forResource: "daemon.json", withExtension: nil, subdirectory: "Fixtures"))
    let message = try JSONDecoder().decode(JSON.self, from: Data(contentsOf: url))
    let state = try #require(message["state"]).decode(DaemonState.self)
    #expect(state.keyboardShortcuts.count == 3)
    let (first, unknown) = state.keyboardShortcuts[0].parsed()
    #expect(unknown.isEmpty)
    #expect(first?.bindings.contains { $0.sequence == (try? seq("command+p")) && $0.action == .off } == true)
    let second = try #require(state.keyboardShortcuts[1].parsed().block)
    #expect(second.context == [.sessionList] && second.device == .ipad && second.overrides)
    #expect(
        second.bindings.contains { $0.sequence == (try? seq("command+j x")) && $0.action == .action(.stopSession) })
    // A key bound per kind: one binding per kind.
    let third = try #require(state.keyboardShortcuts[2].parsed().block)
    #expect(third.context == [.picker, .projectPicker])
    #expect(
        Set(third.bindings) == [
            KeymapBinding(try seq("return"), .action(.chooseProject), scope: .kind(.project)),
            KeymapBinding(try seq("return"), .off, scope: .kind(.folder)),
        ])
}

/// Every default runs in its context, isn't the system's or a plain key where text is typed, and clashes with nothing,
/// on every device; only Open Gates' ⇧⌘G takes a standard command's key over (Find Previous, which Piton doesn't
/// have). Every action is bound by default but Refresh Credentials, which clears secrets and restarts sessions and has
/// no key unless the user binds one.
@Test func theDefaultsAreValid() throws {
    let takenOver: Set<KeySequence> = [try seq("shift+command+g")]
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        for path in KeymapContext.allCases.map(\.path) {
            let unclean = keymap.resolved(on: path).filter { entry in
                entry.issues.contains { issue in
                    switch issue {
                    case .takesStandard: !takenOver.contains(entry.binding.sequence)
                    case .outsideContext, .systemKey, .fieldKey, .prefixClash, .unmarkedOverride: true
                    }
                }
            }
            #expect(unclean.isEmpty, "\(device) \(path): \(unclean.map { "\($0.binding) \($0.issues)" })")
        }
    }
    let bound = Set(
        Keymap.defaults.flatMap(\.bindings).compactMap { binding -> AppAction? in
            if case .action(let action) = binding.action { return action }
            return nil
        })
    // Copy Inspected's default is ⌘C, the Edit menu's: the window answers it while the Inspector is open, not a binding. A picker
    // row's actions past its first four places (favorites, copying, links, the tracker step's menu) have no key. A
    // chat's Clear Context and memory editor are in its menu and the palette. The model control's direct lists are
    // reached through its overview (⇧⌘M). Parent's Chat has no key: the app's chat binds one when asked.
    #expect(
        bound
            == Set(AppAction.allCases).subtracting([
                .refreshCredentials, .clearContext, .editChatMemory, .copyInspected, .toggleFavorite, .openParentChat,
                .changeModel, .changeThinking,
                .copyAbsolutePath, .copyHomeRelativePath,
                .copyFolderName,
                .openItemPage, .copyItemLink, .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker,
            ]))
}

/// A plain name of a row action binds each kind it has; a kind's own binding wins over one for every row only when
/// it's deeper or later, and a later one for every row takes the key back from it.
@Test func rowKindsLayerLikeKeys() throws {
    let projects = KeymapContext.projectPicker.path
    let keymap = Keymap(
        file: [
            wire(["picker", "project_picker"], [("command+u", .action("project_picker.copy_absolute_path"))]),
            wire(
                ["picker", "project_picker"], [("return", .perKind(["folder": .action("project_picker.open_folder")]))]),
        ], device: .mac)
    // copy_absolute_path is for projects and folders: both.
    #expect(keymap.resolve(try seq("command+u"), on: projects, kind: .project) == .action(.copyAbsolutePath))
    #expect(keymap.resolve(try seq("command+u"), on: projects, kind: .folder) == .action(.copyAbsolutePath))
    // The later folder entry replaces only the folder's ↩.
    #expect(keymap.resolve(try seq("return"), on: projects, kind: .folder) == .action(.openFolder))
    #expect(keymap.resolve(try seq("return"), on: projects, kind: .project) == .action(.chooseProject))
    // A later `false` for every row turns ↩ off for both.
    let off = Keymap(file: keymap.file + [wire(["picker", "project_picker"], [("return", .off)])], device: .mac)
    #expect(off.resolve(try seq("return"), on: projects, kind: .folder) == .off)
    #expect(off.resolve(try seq("return"), on: projects, kind: .project) == .off)
    // A plain name of a page action applies to any row.
    let page = Keymap(
        file: [
            wire(["picker", "tracker_picker"], [("command+e", .action("tracker_picker.open_prompt_in_new_worker"))])
        ], device: .ipad)
    #expect(
        page.resolve(try seq("command+e"), on: KeymapContext.trackerPicker.path, kind: .started)
            == .action(.openTrackerPromptInNewWorker))
}

/// A row action under a kind it doesn't have can't run there: shown in Settings, not bound.
@Test func aRowActionUnderAnotherKindIsRefused() throws {
    let keymap = Keymap(
        file: [
            wire(
                ["picker", "project_picker"],
                [("command+u", .perKind(["folder": .action("project_picker.open_prompt_in_source")]))])
        ],
        device: .mac)
    let issues = keymap.resolved(on: KeymapContext.projectPicker.path).filter {
        $0.binding.sequence == (try? seq("command+u"))
    }
    .flatMap(\.issues)
    #expect(issues == [.outsideContext])
    #expect(keymap.resolve(try seq("command+u"), on: KeymapContext.projectPicker.path, kind: .folder) == .unbound)
    // A kind the context doesn't have is left out and listed.
    let unknown = Keymap(
        file: [
            wire(
                ["picker", "project_picker"],
                [("return", .perKind(["new": .action("tracker_picker.start_item_session")]))])
        ],
        device: .mac)
    #expect(unknown.unknown == ["return.new"])
}

/// Settings' new value for a key keeps what the key does for the other kinds there.
@Test func recordingOneKindKeepsTheOthers() throws {
    let file = [wire(["picker", "project_picker"], [("command+c", .action("project_picker.copy_absolute_path"))])]
    let keymap = Keymap(file: file, device: .mac)
    let change = keymap.change(
        try seq("command+c"), to: .action(.toggleFolder), for: [.folder], in: .projectPicker, device: nil)
    #expect(change.value == .perKind([.project: .action(.copyAbsolutePath), .folder: .action(.toggleFolder)]))
    // Back to the plain name once it alone covers what's there.
    let applied = Keymap(
        file: [
            wire(
                ["picker", "project_picker"],
                [
                    (
                        "command+c",
                        .perKind([
                            "project": .action("project_picker.copy_absolute_path"),
                            "folder": .action("project_picker.toggle_folder"),
                        ])
                    )
                ])
        ], device: .mac)
    let back = applied.change(
        try seq("command+c"), to: .action(.copyAbsolutePath), for: [.folder], in: .projectPicker, device: nil)
    #expect(back.value == .every(.action(.copyAbsolutePath)))
    // Removing an action's kinds removes the key when nothing's left.
    let gone = keymap.change(try seq("command+c"), to: nil, for: [.project, .folder], in: .projectPicker, device: nil)
    #expect(gone.value == nil)
    // A page's action, or one outside a picker with kinds: the plain value.
    #expect(
        keymap.change(try seq("command+e"), to: .action(.selectNextTab), for: [], in: .trackerPicker, device: nil).value
            == .every(.action(.selectNextTab)))
}

/// ↩ and ⇥ are bindable where text is typed; characters, editing, and Esc aren't, and arrows only for an action that
/// gives them back.
@Test func plainKeysInTextContexts() throws {
    let keymap = Keymap(file: [], device: .mac)
    #expect(
        keymap.check(try seq("tab"), for: .startSession, in: .app, device: nil)
            == .conflict(.toggleInspectorView, .inspector, .mac))
    #expect(keymap.check(try seq("tab"), for: .openPromptInNewWorker, in: .projectPicker, device: nil) == .ok)
    #expect(keymap.check(try seq("j"), for: .startSession, in: .app, device: nil) == .fieldKey(.types))
    #expect(keymap.check(try seq("delete"), for: .startSession, in: .app, device: nil) == .fieldKey(.edits))
    #expect(
        keymap.check(try seq("up"), for: .openPromptInNewWorker, in: .projectPicker, device: nil) == .fieldKey(.moves))
    #expect(keymap.check(try seq("down"), for: .openFolder, in: .projectPicker, device: nil) == .ok)
    #expect(keymap.check(try seq("shift+return"), for: .sendOrSteer, in: .prompt, device: nil) == .fieldKey(.edits))
}

@Test func precedenceIsDepthThenDeviceThenOrder() throws {
    let keymap = Keymap(
        file: [
            wire([("command+k", .action("app.open_command_palette")), ("command+p", .off)]),
            wire(device: "ipad", [("command+k", .action("app.start_session"))]),
            wire(["session_list"], [("command+k", .action("app.stop_session"))]),
            wire([("command+k", .action("app.stop_session"))]),
        ], device: .mac)
    // On the Mac the iPad block is gone; the later window block wins over the earlier one.
    #expect(keymap.resolve(try seq("command+k"), on: window) == .action(.stopSession))
    // The session list's own binding is deeper.
    #expect(keymap.resolve(try seq("command+k"), on: list) == .action(.stopSession))
    #expect(keymap.resolve(try seq("command+p"), on: window) == .off)
    let ipad = Keymap(file: keymap.file, device: .ipad)
    // A device block beats a later block without one.
    #expect(ipad.resolve(try seq("command+k"), on: window) == .action(.startSession))
    #expect(ipad.menuChord(for: .startSession, on: window) == (try chord("command+n")))
}

@Test func aDeeperFalseOrOverrideChangesTheMenu() throws {
    let keymap = Keymap(
        file: [
            wire(["conversation"], [("command+p", .off)]),
            wire(["conversation"], overrides: true, [("command+n", .action("app.open_command_palette"))]),
        ], device: .mac)
    #expect(keymap.menuChord(for: .openCommandPalette, on: window) == (try chord("command+p")))
    #expect(keymap.menuChord(for: .openCommandPalette, on: conversation) == (try chord("command+n")))
    #expect(keymap.menuChord(for: .startSession, on: conversation) == nil)
    #expect(keymap.resolve(try seq("command+p"), on: conversation) == .off)
}

@Test func contextsMatchInOrderNotAdjacent() {
    let block = KeymapBlock(context: [.conversation], bindings: [])
    #expect(block.depth(on: conversation) == 1)
    #expect(block.depth(on: list) == nil)
    #expect(KeymapBlock(bindings: []).depth(on: list) == 0)
}

@Test func issuesAreReported() throws {
    let keymap = Keymap(
        file: [
            wire([("j", .action("app.start_session")), ("command+c", .action("app.stop_session"))]),
            wire(["conversation"], [("command+k", .action("prompt.change_model"))]),
            wire(
                ["session_list"],
                [("command+n", .action("app.select_next_session")), ("x", .action("app.stop_session"))]),
        ], device: .mac)
    func issues(_ sequence: String, _ path: [KeymapContext]) throws -> [KeymapIssue] {
        let wanted = try seq(sequence)
        return keymap.resolved(on: path).filter { $0.binding.sequence == wanted }.flatMap(\.issues)
    }
    #expect(try issues("j", window) == [.fieldKey(.types)])
    // A standard command's key: bound, taking it over, with a warning; the system's: not bound.
    #expect(try issues("command+c", window) == [.takesStandard("Copy")])
    #expect(try issues("command+k", conversation) == [.outsideContext])
    // A user binding taking a default's key in a deeper context, without `override`: bound, with a warning.
    #expect(try issues("command+n", list) == [.unmarkedOverride(.startSession)])
    #expect(keymap.resolve(try seq("command+n"), on: list) == .action(.selectNextSession))
    // A plain key is fine where nothing types.
    #expect(try issues("x", list).isEmpty)
    #expect(keymap.resolve(try seq("j"), on: window) == .unbound)
}

@Test func aPrefixAndAnExactBindingClash() throws {
    let keymap = Keymap(
        file: [wire([("command+u", .action("app.start_session")), ("command+u u", .action("app.stop_session"))])],
        device: .mac)
    let entries = keymap.resolved(on: window)
    let lost = entries.filter { $0.issues.contains { if case .prefixClash = $0 { true } else { false } } }
    #expect(lost.count == 1)
    // The later one (the sequence) keeps it.
    #expect(keymap.resolve(try seq("command+u"), on: window) == .prefix)
}

@Test func theMatcherRunsWaitsAndCancels() throws {
    let keymap = Keymap(
        file: [
            wire(
                ["conversation"],
                [("command+u u", .action("app.stop_session")), ("command+u h", .action("app.start_session"))])
        ],
        device: .mac)
    var matcher = SequenceMatcher()
    #expect(matcher.press(try chord("command+n"), keymap: keymap, path: window) == .run(.startSession))
    #expect(matcher.press(try chord("k"), keymap: keymap, path: window) == .passThrough)
    // A prefix waits, then completes.
    #expect(
        matcher.press(try chord("command+u"), keymap: keymap, path: conversation) == .pending([try chord("command+u")]))
    #expect(matcher.press(try chord("u"), keymap: keymap, path: conversation) == .run(.stopSession))
    // Esc cancels.
    _ = matcher.press(try chord("command+u"), keymap: keymap, path: conversation)
    #expect(matcher.press(KeyChord(.escape), keymap: keymap, path: conversation) == .cancelled)
    #expect(matcher.state == .idle)
    // A key that matches nothing cancels and is dropped, the same with any key typed while pending (iOS).
    _ = matcher.press(try chord("command+u"), keymap: keymap, path: conversation)
    #expect(matcher.press(try chord("z"), keymap: keymap, path: conversation) == .cancelled)
    _ = matcher.press(try chord("command+u"), keymap: keymap, path: conversation)
    #expect(matcher.press(try chord("command+n"), keymap: keymap, path: conversation) == .cancelled)
    // A focus change cancels.
    _ = matcher.press(try chord("command+u"), keymap: keymap, path: conversation)
    matcher.cancel()
    #expect(matcher.state == .idle)
    // Outside the conversation ⌘U isn't a prefix.
    #expect(matcher.press(try chord("command+u"), keymap: keymap, path: list) == .passThrough)
    // A winning false is swallowed, not passed on.
    let off = Keymap(file: [wire([("command+p", .off)])], device: .mac)
    #expect(matcher.press(try chord("command+p"), keymap: off, path: window) == .off)
}

@Test func aWriteIsCheckedForTheDevicesItCovers() throws {
    let keymap = Keymap(file: [wire(device: "mac", [("command+k", .action("app.open_command_palette"))])], device: .mac)
    // ⌘K in the window is checked against the contexts inside it: every picker's ⌘K (a row's actions) is there on
    // every device.
    #expect(
        keymap.check(try seq("command+k"), for: .startSession, in: .app, device: .ipad)
            == .conflict(.showPickerActions, .picker, .ipad))
    #expect(
        keymap.check(try seq("command+k"), for: .startSession, in: .app, device: .mac)
            == .conflict(.openCommandPalette, .app, .mac))
    // ⌘U is free on the iPad.
    #expect(keymap.check(try seq("command+u"), for: .startSession, in: .app, device: .ipad) == .ok)
    #expect(
        keymap.check(try seq("command+p"), for: .startSession, in: .app, device: .ipad)
            == .conflict(.openCommandPalette, .app, .ipad))
    // ⌘E is a standard command's on the Mac only: a binding may take it over there too. ⌘Space is the system's.
    #expect(keymap.check(try seq("command+e"), for: .startSession, in: .app, device: .ipad) == .ok)
    #expect(keymap.check(try seq("command+e"), for: .startSession, in: .app, device: nil) == .ok)
    #expect(keymap.check(try seq("command+space"), for: .startSession, in: .app, device: nil) == .systemKey(.mac))
    // Text editing's keys stay the system's on iOS: its shortcuts are registered with the system.
    #expect(keymap.check(try seq("command+c"), for: .startSession, in: .app, device: .iphone) == .systemKey(.iphone))
    #expect(keymap.check(try seq("k"), for: .startSession, in: .app, device: nil) == .fieldKey(.types))
    #expect(keymap.check(try seq("j"), for: .selectNextSession, in: .sessionList, device: nil) == .ok)
    #expect(keymap.check(try seq("command+k"), for: .changeModel, in: .app, device: nil) == .outsideContext)
    // A prefix of another binding conflicts too, and siblings don't.
    #expect(
        keymap.check(try seq("command+n x"), for: .stopSession, in: .app, device: .mac)
            == .conflict(.startSession, .app, .mac))
    #expect(keymap.check(try seq("x"), for: .stopSession, in: .sessionList, device: nil) == .ok)
    // A binding added in the window is checked against deeper contexts too.
    let deeper = Keymap(file: [wire(["session_list"], [("command+u x", .action("app.stop_session"))])], device: .mac)
    #expect(
        deeper.check(try seq("command+u"), for: .startSession, in: .app, device: nil)
            == .conflict(.stopSession, .sessionList, .mac))
}

/// Removing a shortcut writes where the removal wins: Settings' own block loses the key; anything else gets `false` in
/// the binding's own context, for devices at least as specific as its block's.
@Test func aRemovalWins() throws {
    let file = [
        wire(device: "ipad", [("shift+command+n", .action("app.start_session"))]),
        wire(["session_list"], [("x", .action("app.stop_session"))]),
    ]
    let ipad = Keymap(file: file, device: .ipad)
    func binding(_ sequence: String, _ path: [KeymapContext]) throws -> ActiveBinding {
        let wanted = try seq(sequence)
        return try #require(ipad.active(on: path).first { $0.sequence == wanted })
    }
    // The iPad block's own key, removed with Applies to "every device": deleted from that block (ipad), not a `false`
    // in a block for every device, which would lose.
    let own = ipad.removal(of: try binding("shift+command+n", window), applyingTo: nil)
    #expect(own.device == .ipad && own.context == .app && own.change.value == nil)
    // A deeper context's binding is removed in that context.
    let deeper = ipad.removal(of: try binding("x", list), applyingTo: nil)
    #expect(deeper.context == .sessionList && deeper.change.value == nil)
    // A default is turned off, and the `false` wins once written.
    let builtIn = ipad.removal(of: try binding("command+p", window), applyingTo: .mobile)
    #expect(builtIn.change.value == .every(.off) && builtIn.device == .mobile)
    let after = Keymap(file: file + [wire(device: "mobile", [("command+p", .off)])], device: .ipad)
    #expect(after.resolve(try seq("command+p"), on: window) == .off)
    // A binding from an `override` block after Settings' own block: the `false` goes in a new block at the end.
    let overridden = [
        wire(["conversation"], [("command+k", .action("app.stop_session"))]),
        wire(["conversation"], overrides: true, [("command+n", .action("app.open_command_palette"))]),
    ]
    let mac = Keymap(file: overridden, device: .mac)
    let fromOverride = try #require(
        mac.active(on: conversation).first { $0.sequence == (try? seq("command+n")) })
    let removal = mac.removal(of: fromOverride, applyingTo: nil)
    #expect(removal.change.value == .every(.off) && removal.appendBlock && removal.context == .conversation)
    let removed = Keymap(file: overridden + [wire(["conversation"], [("command+n", .off)])], device: .mac)
    #expect(removed.resolve(try seq("command+n"), on: conversation) == .off)
}

/// Esc and ⌘W close the topmost modal, then the one below it; with none open they close nothing (⌘W then reaches the
/// window).
@MainActor @Test func escAndCommandWCloseTheTopmostModal() throws {
    #expect(ModalStack.closes(KeyChord(.escape)))
    #expect(ModalStack.closes(try chord("command+w")))
    #expect(!ModalStack.closes(try chord("shift+command+w")))
    #expect(!ModalStack.closes(try chord("w")))
    let stack = ModalStack()
    var closed: [String] = []
    let sheet = UUID()
    let question = UUID()
    stack.push(sheet) { closed.append("sheet") }
    stack.push(question) {
        closed.append("question")
        stack.remove(question)
    }
    #expect(stack.closeTop())
    #expect(closed == ["question"])
    #expect(stack.closeTop())
    #expect(closed == ["question", "sheet"])
    stack.remove(sheet)
    #expect(stack.isEmpty)
    #expect(!stack.closeTop())
}

/// Inside the floating chat, ⌘T switches its chat instead of the window's session, and ⇧⌘↩ opens it in the window;
/// ⇧⌘P opens the project's chat from anywhere.
@Test func theFloatingChatsKeys() throws {
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        let floating: [KeymapContext] = [.app, .floatingChat, .conversation, .prompt]
        #expect(keymap.resolve(try seq("command+t"), on: floating) == .action(.switchFloatingChat))
        #expect(keymap.resolve(try seq("command+t"), on: window) == .action(.switchSession))
        #expect(keymap.resolve(try seq("shift+command+return"), on: floating) == .action(.openFloatingChatInWindow))
        #expect(keymap.resolve(try seq("shift+command+p"), on: window) == .action(.openProjectChat))
    }
}

/// The four new-session triggers: ⌘ an empty prompt, ⌃ the tracker, ⇧ in the project on screen.
@Test func theNewSessionTriggersKeys() throws {
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        #expect(keymap.resolve(try seq("command+n"), on: window) == .action(.startSession))
        #expect(keymap.resolve(try seq("control+n"), on: window) == .action(.startSessionFromTracker))
        #expect(keymap.resolve(try seq("shift+command+n"), on: window) == .action(.startSessionInCurrentProject))
        #expect(
            keymap.resolve(try seq("control+shift+n"), on: window) == .action(.startSessionFromTrackerInCurrentProject))
    }
}

@Test func availabilityFollowsThePath() {
    #expect(
        AppAction.available(on: window, device: .mac) == [
            .startSession, .startSessionFromTracker, .startSessionInCurrentProject,
            .startSessionFromTrackerInCurrentProject, .renameSession, .stopSession, .clearContext, .editChatMemory,
            .openFloatingChat, .openAppChat, .openProjectChat, .openParentChat, .refreshCredentials,
            .openCommandPalette, .switchSession, .selectNextSession, .selectPreviousSession,
        ])
    #expect(
        AppAction.available(on: [.app, .floatingChat], device: .mac).filter { $0.context == .floatingChat } == [
            .switchFloatingChat, .openFloatingChatInWindow,
        ])
    #expect(AppAction.available(on: [.app, .conversation, .prompt], device: .mac).contains(.changeModel))
    #expect(!AppAction.available(on: list, device: .mac).contains(.changeModel))
}

@Test func unknownNamesAreLeftOutAndListed() {
    let keymap = Keymap(
        file: [wire(["diff_review"], [("x", .action("app.start_session"))]), wire([("command+k", .action("fly"))])],
        device: .mac)
    #expect(keymap.unknown == ["context diff_review", "command+k = fly"])
    #expect(keymap.layers.count == Keymap.defaults.count + 1)
}

@Test func fuzzyMatchingRanksWordStartsAndRuns() {
    let titles = ["Previous Session", "Stop Session", "New Session", "Next Session"]
    #expect(FuzzyMatch.score("xyz", in: "New Session") == nil)
    #expect(FuzzyMatch.rank(titles, query: "ns", title: { $0 }).first == "New Session")
    #expect(FuzzyMatch.rank(titles, query: "session", title: { $0 }) == titles)
}

@Test func theCacheKeepsTheHostsBlocks() throws {
    let suite = "piton.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let url = try #require(Bundle.module.url(forResource: "daemon.json", withExtension: nil, subdirectory: "Fixtures"))
    let state = try #require(try JSONDecoder().decode(JSON.self, from: Data(contentsOf: url))["state"])
        .decode(DaemonState.self)
    let cache = KeymapCache(defaults: defaults)
    #expect(cache.blocks().isEmpty)
    cache.cache(state)
    #expect(cache.blocks() == state.keyboardShortcuts)
}

@Test func anEditRequestCarriesItsChanges() throws {
    let request = Request.keyboardEdit(
        context: [.sessionList], device: .ipad, newBlock: true,
        changes: [
            KeymapChange(try seq("j"), .action(.selectNextSession)), KeymapChange(try seq("x"), .every(.off)),
            KeymapChange(try seq("k"), nil),
            KeymapChange(try seq("return"), .perKind([.project: .action(.chooseProject), .folder: .off])),
        ])
    let json = request.json(id: "1")
    #expect(json["type"] == .string("keyboard.edit"))
    #expect(json["context"] == .array([.string("session_list")]))
    #expect(json["device"] == .string("ipad"))
    #expect(json["new_block"] == .bool(true))
    #expect(json["changes"]?[2]?["binding"] == .null)
    #expect(json["changes"]?[1]?["binding"] == .bool(false))
    #expect(
        json["changes"]?[3]?["binding"]
            == .object(["project": .string("project_picker.choose_project"), "folder": .bool(false)]))
}

/// Removing a two-kind action from a key it shares with another kind's action takes only its own kind: the other
/// action keeps the key.
@Test func removingASharedKeysActionKeepsTheOtherKind() throws {
    let file = [
        wire(
            ["picker", "project_picker"],
            [
                (
                    "command+u",
                    .perKind([
                        "project": .action("project_picker.copy_absolute_path"),
                        "folder": .action("project_picker.toggle_folder"),
                    ])
                )
            ])
    ]
    let keymap = Keymap(file: file, device: .mac)
    let binding = try #require(
        keymap.active(on: KeymapContext.projectPicker.path, kind: .project).first {
            $0.sequence == (try? seq("command+u"))
        })
    #expect(binding.binding == .action(.copyAbsolutePath))
    let removal = keymap.removal(of: binding, applyingTo: nil)
    // What's left is toggle_folder on folders: its plain name says exactly that.
    #expect(removal.change.value == .every(.action(.toggleFolder)))
    // Which kinds the key covers, for Settings' note: a plain name covers both.
    let plain = Keymap(
        file: [wire(["picker", "project_picker"], [("command+u", .action("project_picker.copy_absolute_path"))])],
        device: .mac)
    #expect(
        plain.kinds(running: .copyAbsolutePath, on: try seq("command+u"), at: .projectPicker) == [.project, .folder])
    #expect(keymap.kinds(running: .copyAbsolutePath, on: try seq("command+u"), at: .projectPicker) == [.project])
}

/// Removing a default per-kind key turns it off for that action's kinds only: the other kind keeps its default.
@Test func removingADefaultKindKeepsTheOtherKind() throws {
    let keymap = Keymap(file: [], device: .mac)
    let projects = KeymapContext.projectPicker.path
    let binding = try #require(
        keymap.active(on: projects, kind: .folder).first { $0.sequence == (try? seq("return")) })
    let removal = keymap.removal(of: binding, applyingTo: nil)
    #expect(removal.change.value == .perKind([.folder: .off]))
    let after = Keymap(
        file: [wire(["picker", "project_picker"], [("return", .perKind(["folder": .off]))])], device: .mac)
    #expect(after.resolve(try seq("return"), on: projects, kind: .folder) == .off)
    #expect(after.resolve(try seq("return"), on: projects, kind: .project) == .action(.chooseProject))
}

/// Esc isn't a picker's binding (the picker's own: menu, step, close).
@Test func escapeIsntAPickerBinding() throws {
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        #expect(keymap.resolve(try seq("escape"), on: KeymapContext.projectPicker.path, kind: .project) == .unbound)
    }
}

/// The prompt box sends on ↩ (a steer while the agent works) and follows up on ⌥↩, by default; ↩ binds nowhere else a
/// field types, and other plain keys stay refused in the box.
@Test func returnSendsFromTheBox() throws {
    let keymap = Keymap(file: [], device: .mac)
    let prompt: [KeymapContext] = [.app, .conversation, .prompt]
    #expect(keymap.resolve(try seq("return"), on: prompt) == .action(.sendOrSteer))
    #expect(keymap.resolve(try seq("option+return"), on: prompt) == .action(.sendOrFollowUp))
    #expect(keymap.resolve(try seq("shift+return"), on: prompt) == .unbound, "⇧↩ breaks the line")
    #expect(keymap.resolved(on: prompt).flatMap(\.issues).allSatisfy { $0.keepsBinding }, "nothing refused")
    #expect(
        keymap.check(try seq("return"), for: .sendOrFollowUp, in: .prompt, device: nil)
            == .conflict(.sendOrSteer, .prompt, .mac))
    #expect(keymap.check(try seq("k"), for: .sendOrSteer, in: .prompt, device: nil) == .fieldKey(.types))
    // ↩ is bindable wherever a field is: a field's submit, the box's send.
    #expect(
        keymap.check(try seq("return"), for: .startSession, in: .conversation, device: nil)
            == .conflict(.sendOrSteer, .prompt, .mac))
}

/// ↑ in the prompt box edits the queued message closest to it, by default; it's the one action whose key goes on to the
/// box (the caret) when it can't run.
@Test func upEditsTheLastQueuedMessage() throws {
    let keymap = Keymap(file: [], device: .mac)
    let prompt: [KeymapContext] = [.app, .conversation, .prompt]
    #expect(keymap.resolve(try seq("up"), on: prompt) == .action(.editLastQueued))
    #expect(keymap.resolve(try seq("up"), on: [.app, .conversation]) == .unbound, "only in the box")
    #expect(keymap.resolved(on: prompt).flatMap(\.issues).allSatisfy { $0.keepsBinding }, "nothing refused")
    #expect(keymap.check(try seq("down"), for: .editLastQueued, in: .prompt, device: nil) == .ok)
    // Another action on ↑ in the box would take the caret's key: refused.
    #expect(keymap.check(try seq("up"), for: .changeModel, in: .prompt, device: nil) == .fieldKey(.moves))
    #expect(
        AppAction.allCases.filter(\.passesThroughWhenUnavailable) == [
            .selectParentFolder, .openFolder, .closeFolder, .selectNextTab, .selectPreviousTab, .editLastQueued,
            .cancelEdit,
        ])
}

/// Esc in the prompt box cancels editing a queued message, by default; when no message is open, it goes on to the box.
@Test func escapeCancelsEditingAQueuedMessage() throws {
    let keymap = Keymap(file: [], device: .mac)
    let prompt: [KeymapContext] = [.app, .conversation, .prompt]
    #expect(keymap.resolve(try seq("escape"), on: prompt) == .action(.cancelEdit))
    #expect(keymap.resolve(try seq("escape"), on: [.app, .conversation]) == .unbound, "only in the box")
    #expect(keymap.resolved(on: prompt).flatMap(\.issues).allSatisfy { $0.keepsBinding }, "nothing refused")
}
