import Foundation
import Testing

@testable import PitonKit

private func chord(_ text: String) throws -> KeyChord { try KeyChord(parsing: text) }
private func seq(_ text: String) throws -> KeySequence { try KeySequence(parsing: text) }

func wire(
    _ context: [String], device: String? = nil, _ bindings: [(String, KeymapBlockWire.BindingWire)]
) -> KeymapBlockWire {
    KeymapBlockWire(context: context, device: device, bindings: bindings)
}

/// A window block.
func wire(device: String? = nil, _ bindings: [(String, KeymapBlockWire.BindingWire)]) -> KeymapBlockWire {
    wire([], device: device, bindings)
}

private let window: [KeymapContext] = [.app]
private let list: [KeymapContext] = [.app, .sessionList]
private let conversation: [KeymapContext] = [.app, .conversation]

/// Every action's name starts with a context it runs in (`AppAction.context` stops on one that doesn't).
@Test func everyActionNameStartsWithItsContext() {
    for action in AppAction.builtIn {
        let prefix = String(action.rawValue.prefix { $0 != "." })
        #expect(KeymapContext(rawValue: prefix) != nil, "\(action.rawValue)")
        #expect(AppAction(rawValue: action.rawValue) == action)
    }
}

/// Each kind of flag has an action named by its key, listed after Flag Session; a kind
/// that's gone is listed while it still has a shortcut, which runs all the same.
@Test func aKindOfFlagHasItsOwnAction() throws {
    let monitoring = SessionFlagKind(key: "monitoring", name: "Monitoring", color: .blue)
    let onHold = SessionFlagKind(key: "on_hold", name: "On Hold", color: .yellow)
    let action = try #require(AppAction(rawValue: "app.flag_session_as.on_hold"))
    #expect(action == .flagSessionAs("on_hold") && action.rawValue == "app.flag_session_as.on_hold")
    #expect(AppAction(rawValue: "app.flag_session_as.") == nil)
    #expect(action.title([monitoring, onHold]) == "Flag as On Hold…")
    #expect(action.title([monitoring]) == "Flag as on_hold…", "it's gone")
    let listed = { (flags: [SessionFlagKind], bound: [String]) in
        AppAction.all(flags: flags, bound: bound).filter { !AppAction.builtIn.contains($0) }
    }
    #expect(listed([], []).isEmpty)
    #expect(
        listed([monitoring, onHold], ["on_hold", "old"]).map(\.rawValue).map { $0.split(separator: ".").last } == [
            "monitoring", "on_hold", "old",
        ])
    let keymap = Keymap(file: [wire([("command+1", .action("app.flag_session_as.on_hold"))])], device: .mac)
    #expect(keymap.resolve(try seq("command+1"), on: window) == .action(action))
    #expect(keymap.boundFlags == ["on_hold"] && keymap.unknown.isEmpty)
    #expect(KeymapShortcuts(keymap).shortcuts(for: action).map(\.state) == [.added])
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
    #expect(names.actions == AppAction.builtIn.map(\.rawValue))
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
    #expect(try resolve(inBox, "shift+command+u") == .action(.attachImages))
    #expect(try resolve(inBox, "shift+command+a") == .action(.openAssistant), "the window's, from the box too")
    #expect(try resolve(conversation, "shift+command+m") != .action(.openModels), "not outside the box")
    #expect(KeymapContext.prompt.path == inBox)
}

@Test func checkoutAndRuntimeBelongOnlyToNewSessionPrompts() throws {
    let existing = KeymapContext.forPrompt(.session(1))
    let creating = KeymapContext.forPrompt(
        NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .sandbox).target)
    #expect(existing == .prompt)
    #expect(creating.path == existing.path + [.newSessionPrompt])
    let shortcuts: [(String, AppAction)] = [("shift+command+c", .changeCheckout), ("shift+command+r", .changeRuntime)]
    for device in [ClientDevice.mac, .ipad] {
        let keymap = Keymap(file: [], device: device)
        for (key, action) in shortcuts {
            let sequence = try seq(key)
            #expect(keymap.resolve(sequence, on: existing.path) == .unbound)
            #expect(keymap.resolve(sequence, on: creating.path) == .action(action))
            #expect(keymap.check(sequence, for: action, in: existing, on: ClientDevice.allCases) == .outsideContext)
        }
        #expect(keymap.resolve(try seq("shift+command+m"), on: creating.path) == .action(.openModels))
    }
}

/// Each kind the Inspector shows has its own form of the actions they share, in its own context and with the same keys;
/// neither runs in the conversation.
@Test func eachKindOfInspectorHasItsActions() throws {
    let keymap = Keymap(file: [], device: .mac)
    for actions in [SessionInspector.Actions.diagram, .file, .changes] {
        #expect(actions.context.path == [.app, actions.context])
        #expect(
            [actions.close, actions.toggle, actions.copy].compactMap(\.self).allSatisfy {
                $0.context == actions.context
            })
        #expect(keymap.resolve(try seq("escape"), on: actions.context.path) == .action(actions.close))
        #expect(
            keymap.resolve(try seq("tab"), on: actions.context.path) == actions.toggle.map { .action($0) } ?? .unbound)
        #expect(keymap.resolve(try seq("escape"), on: conversation) != .action(actions.close))
    }
    // ⌘W is the window menu's on the Mac: a binding may take it over, but the window closes the Inspector before the
    // keymap.
    #expect(ClientDevice.mac.owner(of: try chord("command+w")) == .standard("Close"))
}

/// macOS's default shortcuts aren't refused on the Mac: a user who freed ⌃↓ or ⌘Space binds it and it runs. iPhone and
/// iPad still refuse the system's keys.
@Test func macBindsWhatMacOSDefaultsUse() throws {
    let file = [
        wire([("control+down", .action("app.start_session")), ("command+space", .action("app.switch_session"))])
    ]
    let mac = Keymap(file: file, device: .mac)
    #expect(mac.resolve(try seq("control+down"), on: window) == .action(.startSession))
    #expect(mac.resolve(try seq("command+space"), on: window) == .action(.switchSession))
    let iphone = Keymap(file: file, device: .iphone)
    #expect(iphone.resolve(try seq("command+space"), on: window) == .unbound)
    #expect(
        iphone.resolved(on: window).contains {
            $0.binding.sequence == (try? seq("command+space")) && $0.issues == [.systemKey]
        })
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
    #expect(second.context == [.sessionList] && second.device == .ipad)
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
/// on every device; none takes a standard command's key over. Every action is bound by default but Refresh Credentials, which clears secrets and restarts sessions and has
/// no key unless the user binds one.
@Test func theDefaultsAreValid() throws {
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        for path in KeymapContext.allCases.map(\.path) {
            let unclean = keymap.resolved(on: path).filter { !$0.issues.isEmpty }
            #expect(unclean.isEmpty, "\(device) \(path): \(unclean.map { "\($0.binding) \($0.issues)" })")
        }
    }
    let bound = Set(
        Keymap.defaults.flatMap(\.bindings).compactMap { binding -> AppAction? in
            if case .action(let action) = binding.action { return action }
            return nil
        })
    // Copy Diagram Source's, Copy File's, and Copy Changes' default is ⌘C, the Edit menu's: the window answers it, not a binding. A picker
    // row's actions past its first four places (favorites, copying, links, the tracker step's menu) have no key. A
    // chat's Clear Context and memory editor are in its menu and the palette. The model control's direct lists are
    // reached through its overview (⇧⌘M). Workstream Chat has no key: the Assistant binds one when asked.
    // Clear Flag is the × over the prompt box, and in the flag's panel. Mark as Unread is in a card's menu and swipe. Restart Session and Compact Context are in the session's menu.
    // Skipping a pick is a button beside it, and an answer on the question's card. Clear Sidebar Filter is Clear under the
    // filter's field, and Esc in it.
    #expect(
        bound
            == Set(AppAction.builtIn).subtracting([
                .refreshCredentials, .clearContext, .editChatMemory, .copyDiagram, .copyFile, .copyChanges,
                .toggleFavorite,
                .openWorkstreamChat, .markSessionUnread, .clearSessionFlag, .restartSession, .compactContext,
                .changeModel, .changeThinking,
                .copyAbsolutePath, .copyHomeRelativePath,
                .copyFolderName,
                .openItemPage, .copyItemLink, .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker,
                .reviewPanel(.skipPick), .clearSidebarFilter,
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

/// ↩ and ⇥ are bindable where text is typed; characters, editing, and Esc aren't, and arrows only for an action that
/// gives them back.
@Test func plainKeysInTextContexts() throws {
    let keymap = Keymap(file: [], device: .mac)
    // ⇥ in the window: an open file's ⇥ is inside it, shadowing, not a conflict.
    #expect(keymap.check(try seq("tab"), for: .startSession, in: .app, on: ClientDevice.allCases) == .ok)
    #expect(
        keymap.check(try seq("tab"), for: .openPromptInNewWorker, in: .projectPicker, on: ClientDevice.allCases) == .ok)
    #expect(keymap.check(try seq("j"), for: .startSession, in: .app, on: ClientDevice.allCases) == .fieldKey(.types))
    #expect(
        keymap.check(try seq("delete"), for: .startSession, in: .app, on: ClientDevice.allCases) == .fieldKey(.edits))
    #expect(
        keymap.check(try seq("up"), for: .openPromptInNewWorker, in: .projectPicker, on: ClientDevice.allCases)
            == .fieldKey(.moves))
    #expect(keymap.check(try seq("down"), for: .openFolder, in: .projectPicker, on: ClientDevice.allCases) == .ok)
    #expect(
        keymap.check(try seq("shift+return"), for: .startSession, in: .conversation, on: ClientDevice.allCases) == .ok)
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
    #expect(ipad.menuChord(for: .startSession, on: window) == (try chord("command+k")))
}

/// The user's bindings of an action are its whole list where they apply: they replace its defaults in that context and
/// for that kind of row, on the devices they cover.
@Test func aBindingReplacesTheActionsDefaults() throws {
    let rebound = Keymap(file: [wire([("option+n", .action("app.start_session"))])], device: .mac)
    #expect(rebound.resolve(try seq("option+n"), on: window) == .action(.startSession))
    #expect(rebound.resolve(try seq("command+n"), on: window) == .unbound, "it goes on to the menus and the field")
    // A leftover `false` on the default changes no action's keys; the key is swallowed.
    let leftover = Keymap(
        file: [wire([("option+n", .action("app.start_session")), ("command+n", .off)])], device: .mac)
    #expect(leftover.sequences(for: .startSession, on: window).map(\.sequence) == [try seq("option+n")])
    #expect(leftover.resolve(try seq("command+n"), on: window) == .off)
    // Listed, the default stays.
    let both = Keymap(
        file: [wire([("command+n", .action("app.start_session")), ("option+n", .action("app.start_session"))])],
        device: .mac)
    #expect(
        Set(both.sequences(for: .startSession, on: window).map(\.sequence)) == [
            try seq("command+n"), try seq("option+n"),
        ])
    // Another context is another list.
    let inner = Keymap(file: [wire(["session_list"], [("x", .action("app.stop_session"))])], device: .mac)
    #expect(inner.resolve(try seq("x"), on: list) == .action(.stopSession))
    #expect(inner.resolve(try seq("shift+command+delete"), on: list) == .action(.stopSession))
    // `false` turns off one key, not the list: Next Tab keeps ⇥.
    let tabs = Keymap(file: [wire(["picker", "tracker_picker"], [("right", .off)])], device: .mac)
    #expect(tabs.resolve(try seq("tab"), on: KeymapContext.trackerPicker.path, kind: .new) == .action(.selectNextTab))
}

/// Per kind of row: folders' ↩ moves to ⌃O, projects keep theirs.
@Test func aKindsBindingReplacesOnlyItsDefault() throws {
    let keymap = Keymap(
        file: [wire(["picker", "project_picker"], [("control+o", .action("project_picker.toggle_folder"))])],
        device: .mac)
    let path = KeymapContext.projectPicker.path
    #expect(keymap.resolve(try seq("control+o"), on: path, kind: .folder) == .action(.toggleFolder))
    #expect(keymap.resolve(try seq("return"), on: path, kind: .folder) == .unbound)
    #expect(keymap.resolve(try seq("return"), on: path, kind: .project) == .action(.chooseProject))
}

/// A narrower device's list replaces the broader ones, the user's own included; a key a device can't use replaces
/// nothing there.
@Test func aNarrowerDevicesListReplacesTheBroader() throws {
    let file = [
        wire(["conversation"], [("control+up", .action("conversation.scroll_lines_up"))]),
        wire(["conversation"], device: "mac", [("control+k", .action("conversation.scroll_lines_up"))]),
    ]
    func keys(_ device: ClientDevice, _ file: [KeymapBlockWire]) -> [String] {
        Keymap(file: file, device: device).sequences(for: .scrollLinesUp, on: conversation).map(\.sequence.description)
    }
    #expect(keys(.mac, file) == ["control+k"])
    #expect(keys(.ipad, file) == ["control+up"])
    #expect(keys(.mac, [file[1]]) == ["control+k"])
    #expect(keys(.iphone, [file[1]]) == ["option+command+up"])
    // ⌘H is the system's on iPhone and iPad: the default stays there.
    let hide = [wire(["conversation"], [("command+h", .action("conversation.scroll_lines_up"))])]
    #expect(keys(.mac, hide) == ["command+h"])
    #expect(keys(.ipad, hide) == ["option+command+up"])
}

/// A file from before a binding replaced the defaults, each new key beside a `false` on the default: the same keys
/// without the `false` lines.
@Test func theFalseLinesBesideNewKeysAreLeftovers() throws {
    let window = [
        ("control+option+command+up", "option+shift+up", "app.scroll_sidebar_up"),
        ("control+option+command+down", "option+shift+down", "app.scroll_sidebar_down"),
    ]
    let conversation = [
        ("option+command+up", "control+up", "conversation.scroll_lines_up"),
        ("option+command+down", "control+down", "conversation.scroll_lines_down"),
        ("option+shift+command+up", "control+shift+up", "conversation.scroll_line_up"),
        ("option+shift+command+down", "control+shift+down", "conversation.scroll_line_down"),
        ("option+command+b", "control+shift+9", "conversation.scroll_to_bottom"),
        ("option+command+right", "control+shift+left_bracket", "conversation.scroll_to_last_response"),
        ("option+command+left", "control+shift+right_bracket", "conversation.scroll_to_first_response"),
    ]
    func file(withFalse: Bool) -> [KeymapBlockWire] {
        [([], window), (["conversation"], conversation)].map { context, rows in
            wire(
                context,
                rows.flatMap { old, new, action -> [(String, KeymapBlockWire.BindingWire)] in
                    (withFalse ? [(old, .off)] : []) + [(new, .action(action))]
                })
        }
    }
    for device in ClientDevice.allCases {
        let before = Keymap(file: file(withFalse: true), device: device)
        let after = Keymap(file: file(withFalse: false), device: device)
        for context in KeymapContext.allCases {
            for kind in [nil] + context.rowKinds.map(Optional.some) {
                func running(_ keymap: Keymap) -> [KeySequence: KeyAction] {
                    Dictionary(
                        uniqueKeysWithValues: keymap.active(on: context.path, kind: kind)
                            .filter { $0.binding != .off }.map { ($0.sequence, $0.binding) })
                }
                #expect(running(before) == running(after), "\(device) \(context)")
            }
        }
    }
}

@Test func aDeeperFalseOrBindingChangesTheMenu() throws {
    let keymap = Keymap(
        file: [
            wire(["conversation"], [("command+p", .off)]),
            wire(["conversation"], [("command+n", .action("app.open_command_palette"))]),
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
    // A user binding taking a default's key in a deeper context: bound, no issue (shadowing, which Settings notes).
    #expect(try issues("command+n", list).isEmpty)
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

/// A recording asks about another action on the same key in the same context, or on a sequence one starts there, on
/// every device the scope covers; either in a context outside or inside it is shadowing, recorded without asking.
@Test func aRecordingIsCheckedForTheDevicesItCovers() throws {
    let keymap = Keymap(
        file: [wire(device: "mac", [("shift+command+k", .action("app.open_command_palette"))])], device: .mac)
    func others(_ check: BindingCheck) -> [AppAction] {
        switch check {
        case .conflicts(let places, _): places.map(\.action)
        case .ok, .outsideContext, .systemKey, .fieldKey: []
        }
    }
    // ⇧⌘K in the window: every picker's ⇧⌘K is inside it, shadowing; the Mac's block has it in the window itself.
    #expect(keymap.check(try seq("shift+command+k"), for: .startSession, in: .app, on: [.ipad]) == .ok)
    #expect(
        others(keymap.check(try seq("shift+command+k"), for: .startSession, in: .app, on: [.mac]))
            == [.openCommandPalette])
    #expect(
        others(keymap.check(try seq("command+p"), for: .startSession, in: .app, on: ClientDevice.allCases))
            == [.openCommandPalette])
    // ⌘M is a standard command's on the Mac only: a binding may take it over there too. No chord is the system's on
    // the Mac (a key that reaches the recorder is free); ⌘Space and ⌃↓ are still the system's on iPhone and iPad.
    #expect(keymap.check(try seq("command+m"), for: .startSession, in: .app, on: ClientDevice.allCases) == .ok)
    #expect(
        keymap.check(try seq("command+space"), for: .startSession, in: .app, on: [.mac]) == .ok)
    #expect(keymap.check(try seq("control+down"), for: .startSession, in: .app, on: [.mac]) == .ok)
    #expect(
        keymap.check(try seq("command+space"), for: .startSession, in: .app, on: ClientDevice.allCases)
            == .systemKey(.iphone))
    // Text editing's keys stay the system's on iOS.
    #expect(
        keymap.check(try seq("command+c"), for: .startSession, in: .app, on: [.iphone])
            == .systemKey(.iphone))
    #expect(keymap.check(try seq("k"), for: .startSession, in: .app, on: ClientDevice.allCases) == .fieldKey(.types))
    #expect(keymap.check(try seq("j"), for: .selectNextSession, in: .sessionList, on: ClientDevice.allCases) == .ok)
    #expect(
        keymap.check(try seq("command+k"), for: .changeModel, in: .app, on: ClientDevice.allCases) == .outsideContext)
    // A sequence another one starts conflicts in the same context; one in a context inside is shadowing.
    #expect(
        others(keymap.check(try seq("command+n x"), for: .stopSession, in: .app, on: [.mac]))
            == [.startSession])
    let deeper = Keymap(file: [wire(["session_list"], [("command+u x", .action("app.stop_session"))])], device: .mac)
    #expect(deeper.check(try seq("command+u"), for: .startSession, in: .app, on: ClientDevice.allCases) == .ok)
    #expect(
        others(deeper.check(try seq("command+u"), for: .selectNextSession, in: .sessionList, on: [.mac])) == [
            .stopSession
        ])
    // A key the window has, recorded in the session list: shadowing, no question.
    #expect(keymap.check(try seq("command+n"), for: .stopSession, in: .sessionList, on: ClientDevice.allCases) == .ok)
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

/// ⌃↩ opens in the window what the floating panel shows, from its prompt box too, where ⇧⌘↩ expands the box and ⇧↩ breaks the line;
/// beside the conversation it gives the Review Panel the window. ⌘T is the same session picker as the window's, whose rows ↩ shows
/// and ⌘↩ opens in the panel. ⇧⌘P opens the project's chat from anywhere.
@Test func theFloatingPanelsKeys() throws {
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        let floating: [KeymapContext] = [.app, .floatingPanel, .conversation, .prompt]
        #expect(keymap.resolve(try seq("command+t"), on: floating) == .action(.switchSession))
        #expect(keymap.resolve(try seq("command+t"), on: window) == .action(.switchSession))
        #expect(keymap.resolve(try seq("shift+command+return"), on: floating) == .action(.toggleFullWindowPrompt))
        #expect(keymap.resolve(try seq("shift+return"), on: floating) == .action(.insertNewline))
        #expect(keymap.resolve(try seq("shift+command+return"), on: floating.dropLast()) == .unbound)
        for path in [floating, floating.dropLast(), [.app, .floatingPanel, .conversation, .question, .questionRows]] {
            #expect(keymap.resolve(try seq("control+return"), on: path) == .action(.openFloatingInWindow))
        }
        #expect(keymap.resolve(try seq("control+return"), on: KeymapContext.prompt.path) == .unbound)
        switch device {
        case .mac, .ipad:
            for path in [[.app, .reviewPanel, .conversation, .prompt], KeymapContext.focusedReviewPanel.path] {
                #expect(
                    keymap.resolve(try seq("control+return"), on: path) == .action(.reviewPanel(.toggleFullWindow)))
                #expect(
                    keymap.resolve(try seq("control+command+return"), on: path) == .action(.reviewPanel(.toggleFocus)))
            }
        case .iphone: break
        }
        let rows = KeymapContext.sessionPicker.path
        #expect(keymap.resolve(try seq("return"), on: rows) == .action(.showSession))
        #expect(keymap.resolve(try seq("command+return"), on: rows) == .action(.openFloating))
        #expect(keymap.resolve(try seq("shift+command+p"), on: window) == .action(.openProjectChat))
    }
}

/// Find in the conversation, and in every session; ↩ and ⇧↩ in the bar go up and down. In the prompt box ⇧⌘G stays the
/// gates', but while matches are marked.
@Test func theSearchKeys() throws {
    let bar: [KeymapContext] = KeymapContext.findBar.path
    for device in ClientDevice.allCases {
        let keymap = Keymap(file: [], device: device)
        for path in [window, bar, KeymapContext.prompt.path] {
            #expect(keymap.resolve(try seq("command+f"), on: path) == .action(.findInSession))
            #expect(keymap.resolve(try seq("shift+command+f"), on: path) == .action(.searchSessions))
            #expect(keymap.resolve(try seq("command+g"), on: path) == .action(.findNext))
        }
        #expect(keymap.resolve(try seq("shift+command+g"), on: bar) == .action(.findPrevious))
        #expect(keymap.resolve(try seq("shift+command+g"), on: KeymapContext.prompt.path) == .action(.openGates))
        #expect(keymap.resolve(try seq("return"), on: bar) == .action(.findPrevious))
        #expect(keymap.resolve(try seq("shift+return"), on: bar) == .action(.findNext))
        #expect(keymap.resolve(try seq("escape"), on: bar) == .action(.closeFind))
        let marked = KeymapContext.prompt.path + [.find]
        #expect(keymap.resolve(try seq("shift+command+g"), on: marked) == .action(.findPrevious))
        #expect(keymap.resolve(try seq("escape"), on: marked) == .action(.closeFind))
        #expect(keymap.resolve(try seq("escape"), on: window + [.find]) == .action(.closeFind))
        #expect(keymap.resolve(try seq("return"), on: marked) == .action(.sendOrSteer), "only the bar's field's")
    }
}

/// The search view's results scroll by the sidebar's keys, the user's own too, unless the view has others.
@Test func theResultsScrollByTheSidebarsKeys() throws {
    let view: [KeymapContext] = [.app, .search, .conversation]
    let defaults = Keymap(file: [], device: .mac)
    #expect(defaults.resolve(try seq("control+option+command+down"), on: view) == .action(.scrollSidebarDown))
    let moved = wire([("option+shift+down", .action("app.scroll_sidebar_down"))])
    let keymap = Keymap(file: [moved], device: .mac)
    #expect(keymap.resolve(try seq("option+shift+down"), on: view) == .action(.scrollSidebarDown))
    let own = Keymap(
        file: [moved, wire(["search"], [("option+j", .action("app.scroll_sidebar_down"))])], device: .mac)
    #expect(own.resolve(try seq("option+j"), on: view) == .action(.scrollSidebarDown))
    #expect(own.resolve(try seq("option+j"), on: window) == .unbound)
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
            .startSessionFromTrackerInCurrentProject, .renameSession, .markSessionUnread, .flagSession,
            .clearSessionFlag, .stopSession,
            .restartSession, .compactContext, .clearContext, .editChatMemory,
            .openFloatingChat, .openAssistant, .openProjectChat, .openWorkstreamChat, .refreshCredentials,
            .openFiles, .openChanges, .toggleReviewPanel, .openCommandPalette, .switchSession, .searchSessions,
            .filterSidebar, .clearSidebarFilter, .findInSession, .findNext,
            .findPrevious, .showSessionActions, .selectNextSession,
            .selectPreviousSession,
            .scrollSidebarUp,
            .scrollSidebarDown, .focus(.left), .focus(.right), .focus(.up), .focus(.down),
        ])
    #expect(
        AppAction.available(on: [.app, .floatingPanel], device: .mac).filter { $0.context == .floatingPanel } == [
            .openFloatingInWindow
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
    #expect(FuzzyMatch("xyz", title: "New Session") == nil)
    #expect(FuzzyMatch.rank(titles, query: "ns", title: { $0 }).first == "New Session")
    #expect(FuzzyMatch.rank(titles, query: "session", title: { $0 }) == titles)
    #expect(FuzzyMatch.rank(titles, query: " ", title: { $0 }) == titles, "no words: every title")
}

/// Each word matches the title or a keyword, in any order; one that matches nothing excludes the row.
@Test func fuzzyMatchingTakesEachWordInTheTitleOrAKeyword() {
    let title = "Settings layout"
    let keywords = ["Piton", "#696"]
    for query in ["piton setti", "setti piton", " piton  696 ", "piton", "layout settings"] {
        #expect(FuzzyMatch(query, title: title, keywords: keywords) != nil, "\(query)")
    }
    #expect(FuzzyMatch("piton zzz", title: title, keywords: keywords) == nil)
    #expect(FuzzyMatch("pitonsetti", title: title, keywords: keywords) == nil, "one word stays in one text")
    #expect(FuzzyMatch("pitonsetti", title: title, keywords: ["Piton Settings"]) != nil, "a word can skip a space")
}

/// Between equal scores, more words in the title rank first; then ties keep the list's order.
@Test func fuzzyMatchingRanksTheTitleFirstBetweenEquals() {
    let rows: [(title: String, keywords: [String])] = [
        ("Alpha", ["Piton", "Settings"]),
        ("Settings", ["Piton"]),
        ("Piton settings", []),
        ("Piton", ["Settings"]),
    ]
    func ranked(_ query: String) -> [String] {
        FuzzyMatch.rank(rows, query: query, title: \.title, keywords: \.keywords).map(\.title)
    }
    #expect(ranked("piton") == ["Piton settings", "Piton", "Alpha", "Settings"])
    #expect(ranked("piton settings") == ["Piton settings", "Settings", "Piton", "Alpha"])
}

/// Letters scattered over a title rank below real matches, whichever field those are in, and are still found.
@Test func fuzzyMatchingRanksScatteredLettersLast() {
    let rows: [(title: String, project: String)] = [
        ("Recover sessions stuck on Claude Code relay errors (image-only prompts, cache_control limit)", "Piton"),
        ("Invalid Config Errors Spreading Across App", "Piton"),
        ("Diagnosing odd server browser timeout", "vpn"),
        ("Diagnose Google\u{2019}s Regional Detection Leaks", "vpn"),
    ]
    let ranked = FuzzyMatch.rank(rows, query: "vpn goo", title: \.title, keywords: { [$0.project] }).map(\.title)
    #expect(ranked.prefix(2) == [rows[3].title, rows[2].title])
    #expect(ranked.contains(rows[1].title))
    #expect(
        FuzzyMatch.rank(
            [("the odd old lamp", []), ("Other", ["tool"])], query: "tool", title: { $0.0 }, keywords: { $0.1 }
        ).map(\.0) == ["Other", "the odd old lamp"])
}

/// Consecutive letters beat gaps, short gaps beat long ones, and word starts beat the middle of a word.
@Test func fuzzyMatchingScoresRunsGapsAndWordStarts() {
    func ranked(_ query: String, _ titles: [String]) -> [String] {
        FuzzyMatch.rank(titles, query: query, title: { $0 })
    }
    #expect(ranked("abc", ["axxxbxxxc", "axbxc", "abc"]) == ["abc", "axbxc", "axxxbxxxc"])
    #expect(
        ranked("log", ["catalog", "changeLog", "change-log", "change log"]).reversed() == [
            "catalog", "changeLog", "change-log", "change log",
        ])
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
    #expect(keymap.resolve(try seq("shift+return"), on: prompt) == .action(.insertNewline))
    #expect(keymap.resolved(on: prompt).flatMap(\.issues).allSatisfy { $0.keepsBinding }, "nothing refused")
    // ↩ in the box is Send or Steer's: another action there asks.
    guard
        case .conflicts(let places, .mac) = keymap.check(
            try seq("return"), for: .sendOrFollowUp, in: .prompt, on: ClientDevice.allCases)
    else {
        Issue.record("↩ in the box should conflict")
        return
    }
    #expect(places.map(\.action) == [.sendOrSteer])
    #expect(keymap.check(try seq("k"), for: .sendOrSteer, in: .prompt, on: ClientDevice.allCases) == .fieldKey(.types))
    // ↩ is bindable wherever a field is; in the conversation, the box's ↩ is inside it: shadowing.
    #expect(keymap.check(try seq("return"), for: .startSession, in: .conversation, on: ClientDevice.allCases) == .ok)
}

/// ↑ in the prompt box edits the queued message closest to it, by default; its key goes on to the box (the caret) when
/// it can't run, as few actions' do.
@Test func upEditsTheLastQueuedMessage() throws {
    let keymap = Keymap(file: [], device: .mac)
    let prompt: [KeymapContext] = [.app, .conversation, .prompt]
    #expect(keymap.resolve(try seq("up"), on: prompt) == .action(.editLastQueued))
    #expect(keymap.resolve(try seq("up"), on: [.app, .conversation]) == .unbound, "only in the box")
    #expect(keymap.resolved(on: prompt).flatMap(\.issues).allSatisfy { $0.keepsBinding }, "nothing refused")
    #expect(keymap.check(try seq("down"), for: .editLastQueued, in: .prompt, on: ClientDevice.allCases) == .ok)
    // Another action on ↑ in the box would take the caret's key: refused.
    #expect(keymap.check(try seq("up"), for: .changeModel, in: .prompt, on: ClientDevice.allCases) == .fieldKey(.moves))
    #expect(
        AppAction.builtIn.filter(\.passesThroughWhenUnavailable) == [
            .closeFind, .focus(.left), .focus(.right), .focus(.up), .focus(.down),
            .selectParentFolder, .openFolder, .closeFolder, .selectNextTab, .selectPreviousTab,
            .editLastQueued,
            .cancelEdit, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow, .goBackInQuestion,
            .scrollQuestionUp, .scrollQuestionDown, .reviewPanel(.close),
        ])
}

/// ⌘. quotes the conversation's selected text, wherever the keys are in it.
@Test(arguments: ClientDevice.allCases) func commandPeriodQuotes(device: ClientDevice) throws {
    let keymap = Keymap(file: [], device: device)
    for path: [KeymapContext] in [
        [.app, .conversation], [.app, .conversation, .prompt], [.app, .floatingPanel, .conversation],
        [.app, .search, .conversation], [.app, .conversation, .question],
    ] {
        #expect(keymap.resolve(try seq("command+period"), on: path) == .action(.quoteSelection), "\(path)")
    }
    #expect(keymap.resolve(try seq("command+period"), on: [.app]) == .unbound)
}

/// ⌃C stops the agent from the conversation and its box; a question with the keys has it for its own no. It can be rebound.
@Test(arguments: ClientDevice.allCases) func controlCStopsTheAgent(device: ClientDevice) throws {
    let keymap = Keymap(file: [], device: device)
    let prompt: [KeymapContext] = [.app, .conversation, .prompt]
    for path in [[.app, .conversation], prompt, [.app, .floatingPanel, .conversation, .prompt]] {
        #expect(keymap.resolve(try seq("control+c"), on: path) == .action(.stopAgent), "\(path)")
    }
    for path in [KeymapContext.question.path, KeymapContext.questionRows.path] {
        #expect(keymap.resolve(try seq("control+c"), on: path) == .action(.refuseQuestion), "\(path)")
    }
    let rebound = Keymap(
        file: [
            KeymapBlockWire(
                context: ["conversation"], device: nil,
                bindings: [("command+shift+period", .action("conversation.stop_agent"))])
        ], device: device)
    #expect(rebound.resolve(try seq("command+shift+period"), on: prompt) == .action(.stopAgent))
    #expect(rebound.resolve(try seq("control+c"), on: prompt) == .unbound)
    #expect(AppAction.builtIn.filter { !$0.runsWhileHeld } == [.stopAgent])
}

/// Esc in the prompt box cancels editing a queued message, by default; when no message is open, it goes on to the box.
@Test func escapeCancelsEditingAQueuedMessage() throws {
    let keymap = Keymap(file: [], device: .mac)
    let prompt: [KeymapContext] = [.app, .conversation, .prompt]
    #expect(keymap.resolve(try seq("escape"), on: prompt) == .action(.cancelEdit))
    #expect(keymap.resolve(try seq("escape"), on: [.app, .conversation]) == .unbound, "only in the box")
    #expect(keymap.resolved(on: prompt).flatMap(\.issues).allSatisfy { $0.keepsBinding }, "nothing refused")
}
