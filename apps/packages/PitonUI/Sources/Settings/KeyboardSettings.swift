import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#endif

/// Settings › Keyboard: every action on this device in one list, grouped by the context it runs in (the page's
/// subsections), with a search over names and keys and filter chips (All, Conflicts, Changed) at the top. Each action
/// is a row (`KeyboardRow`) of shortcut fields with one row action each; the scope switch picks whether edits go to every
/// device's blocks or this device's. Closing the recorder's bubble sets the keys it shows, unless its × cancels; a key
/// another action has in the same context is set only by Swap or Replace. The model is PitonKit's (`KeymapShortcuts`,
/// `KeymapEditor`, `KeymapSearch`); edits go to the host's `config.client.toml` (`[[keyboard.shortcuts]]`) in one
/// batch.
struct KeyboardSettings: View {
    let store: Store
    @State private var scope = Scope.allDevices
    @State private var query = ""
    @State private var filter = Filter.all
    @State private var recording: Recording?
    /// The last refused edit, under its action's row.
    @State private var problem: (action: AppAction, message: String)?
    @State private var alternate = false
    @State private var kept = KeptShortcuts()
    @FocusState private var searchFocused: Bool
    @Environment(\.theme) private var theme
    @Environment(\.horizontalSizeClass) private var width
    @Environment(ActionHandler.self) private var actions

    enum Scope: Hashable {
        case allDevices, thisDevice
    }

    enum Filter: Hashable {
        case all, conflicts, changed
    }

    /// A field being recorded, in the bubble under it.
    struct Recording: Equatable {
        enum Target: Equatable {
            /// A new shortcut, in this context.
            case add(KeymapContext)
            /// In place of this one (an empty turned-off default's field adds in its context).
            case replace(KeymapShortcut)
        }

        let action: AppAction
        let target: Target
        /// The keys typed, and whether ↩, Esc, and ⌘W are recorded too.
        var recorder = ShortcutRecorder()
        /// The bubble's id while it's the window's menu.
        var menuID: UUID?

        var chords: [KeyChord] { recorder.chords }

        var context: KeymapContext {
            switch target {
            case .add(let context): context
            case .replace(let shortcut): shortcut.context
            }
        }

        /// The shortcut it replaces, when it has keys.
        var replacing: KeymapShortcut? {
            switch target {
            case .add: nil
            case .replace(let shortcut): shortcut.binding == nil ? nil : shortcut
            }
        }
    }

    /// What a row asks for.
    enum Intent {
        /// Record for the action, in the bubble under `anchor` (the field's frame in the window).
        case record(AppAction, Recording.Target, anchor: CGRect)
        case delete(AppAction, KeymapShortcut)
        case reset(AppAction, KeymapShortcut)
        case replace(KeymapConflict)
        case swap(KeymapConflict, KeySequence)
    }

    var body: some View {
        let keymap = store.keymap
        let shortcuts = kept.shortcuts(of: keymap)
        let search = KeymapSearch(query)
        let groups = self.groups(shortcuts, search)
        PitonPage(settingsTitle(.keyboard, store), lead: SettingsSection.keyboard.lead) {
            head(shortcuts)
        } content: {
            SettingsFileError(store: store)
            if !keymap.unknown.isEmpty {
                PitonBanner("Not used by this version: " + keymap.unknown.joined(separator: ", "), role: .warning)
            }
            if groups.isEmpty {
                PitonEmptyState(
                    "No shortcuts match", systemImage: "keyboard", hint: "Try an action's name or keys: cmd shift k"
                )
                .frame(maxWidth: .infinity)
                .padding(.top, 40)
            }
            ForEach(groups, id: \.context) { group in
                PitonSection(group.context.title) {
                    ForEach(group.actions) { action in
                        KeyboardRow(
                            action: action, flags: store.flagKinds, shortcuts: shortcuts, recording: recording,
                            alternate: alternate,
                            problem: problem.flatMap { $0.action == action ? $0.message : nil }, intent: handle,
                            recorder: { AnyView(recorder) })
                    }
                }
            }
        }
        // An edit goes to the host: it needs the connection.
        .disabled(store.link != .connected)
        .onChange(of: store.link) { closeRecording() }
        .onDisappear { closeRecording() }
        #if os(macOS)
            // ⌥ held turns a changed shortcut's ↺ into ×. iOS has no modifier observer: there, a swipe deletes it.
            .onModifierKeysChanged(mask: .option) { _, keys in alternate = keys.contains(.option) }
        #endif
        .background {
            switch SettingRowLayout(width: width) {
            case .regular: recorder
            // The fields are on the action's page, which takes the keys (`KeyboardRow`).
            case .compact: EmptyView()
            }
        }
        // The bubble is the window's menu: refresh it as the keys and the verdict change; close recording with it.
        .onChange(of: recording) { showBubble() }
        .onChange(of: actions.menu?.id) { _, id in
            if let recording, let shown = recording.menuID, id != shown { closeRecording() }
        }
    }

    /// Takes the keys while a field records.
    @ViewBuilder private var recorder: some View {
        if recording != nil {
            ChordRecorder(take: take, close: { closeRecording() })
        }
    }

    /// Every action on this device, one per kind of flag included.
    private var listed: [AppAction] {
        AppAction.all(flags: store.flagKinds, bound: store.keymap.boundFlags)
            .filter { $0.devices.contains(store.device) }
    }

    // MARK: Head

    private func head(_ shortcuts: KeymapShortcuts) -> some View {
        let all = listed
        let conflicts = shortcuts.conflicts.count
        let changed = all.filter { shortcuts.shortcuts(for: $0).contains(where: \.isChanged) }.count
        // The search across the page; under it, what's shown (the filters) at the start and where edits go (the
        // devices) at the end, so the two read as different things; one over the other where they don't fit.
        return VStack(alignment: .leading, spacing: theme.space.m) {
            PitonSearchField(
                placeholder: "Search actions or keys: cmd shift, opt w, ⌘R", text: $query,
                focus: $searchFocused, equals: true
            )
            .fieldSurface(focused: searchFocused)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: theme.space.m) {
                    filters(conflicts: conflicts, changed: changed)
                    Spacer(minLength: theme.space.m)
                    scopeSwitch.frame(width: 200)
                }
                VStack(alignment: .leading, spacing: theme.space.s) {
                    filters(conflicts: conflicts, changed: changed)
                    scopeSwitch
                }
            }
        }
        .padding(.top, theme.space.l)
    }

    private func filters(conflicts: Int, changed: Int) -> some View {
        PitonFilterChips(
            selection: $filter,
            chips: [
                .init(value: .all, title: "All"),
                .init(value: .conflicts, title: "Conflicts", count: conflicts, role: .warning),
                .init(value: .changed, title: "Changed", count: changed),
            ]
        )
        .fixedSize()
    }

    private var scopeSwitch: some View {
        PitonSegmented(
            selection: $scope,
            options: [(.allDevices, "All Devices"), (.thisDevice, "This \(Self.name(store.device))")]
        )
        .pitonTooltip("Where your changes go: every device, or only this one", tap: .containerTaps)
    }

    // MARK: Groups

    private struct Group {
        let context: KeymapContext
        let actions: [AppAction]
    }

    /// The contexts and their actions the search and filter leave.
    private func groups(_ shortcuts: KeymapShortcuts, _ search: KeymapSearch) -> [Group] {
        let listed = listed
        return KeymapContext.allCases.compactMap { context in
            let actions = listed.filter { action in
                guard action.context == context else { return false }
                let list = shortcuts.shortcuts(for: action)
                switch filter {
                case .all: break
                case .conflicts:
                    guard
                        list.contains(where: { !shortcuts.conflicts(of: action, $0.sequence, at: $0.context).isEmpty })
                    else { return false }
                case .changed:
                    guard list.contains(where: \.isChanged) else { return false }
                }
                let sequences = list.filter { $0.binding != nil }.map(\.sequence)
                return search.isEmpty || search.matches(title: action.title(store.flagKinds), sequences: sequences)
            }
            return actions.isEmpty ? nil : Group(context: context, actions: actions)
        }
    }

    // MARK: Intents

    private var editor: KeymapEditor {
        KeymapEditor(file: store.keymap.file, scope: keymapScope, device: store.device)
    }

    private var keymapScope: KeymapScope {
        switch scope {
        case .allDevices: .allDevices
        case .thisDevice: .device(store.device)
        }
    }

    private func handle(_ intent: Intent) {
        problem = nil
        switch intent {
        case .record(let action, let target, let anchor):
            startRecording(Recording(action: action, target: target), anchor: anchor)
        case .delete(let action, let shortcut):
            closeRecording()
            send(action) { try editor.delete(shortcut, of: action) }
        case .reset(let action, let shortcut):
            closeRecording()
            reset(action, shortcut)
        case .replace(let conflict):
            send(conflict.kept.action) { try editor.replace(conflict) }
        case .swap(let conflict, let replaced):
            send(conflict.kept.action) { try editor.swap(conflict, replaced: replaced) }
        }
    }

    /// Reset asks first when the default's keys are another action's in that context now.
    private func reset(_ action: AppAction, _ shortcut: KeymapShortcut) {
        let sequence: KeySequence =
            switch shortcut.state {
            case .changed(let replacing): replacing
            case .turnedOff, .untouched, .added: shortcut.sequence
            }
        let check = editor.check(sequence, for: action, in: shortcut.context, replacing: shortcut)
        switch check {
        case .conflicts(let places, let device):
            // Swap gives the other action the changed shortcut; only when it takes it with no new conflict.
            let swappable =
                shortcut.binding != nil && places.count == 1
                && editor.canSwap(sequence, for: action, in: shortcut.context, replacing: shortcut, with: places[0])
            ask(
                sequence, for: action, places: places, device: device,
                swapGives: swappable ? shortcut.sequence : nil,
                replace: {
                    send(action) {
                        try editor.record(
                            sequence, for: action, in: shortcut.context, replacing: shortcut, choice: .replace(places))
                    }
                },
                swap: { other in send(action) { try editor.reset(shortcut, of: action, swapTo: other.action) } })
        case .ok, .outsideContext, .systemKey, .fieldKey:
            send(action) { try editor.reset(shortcut, of: action) }
        }
    }

    /// Plans and sends an edit; a refusal shows under the action's row.
    private func send(_ action: AppAction, _ plan: () throws -> [KeymapBlockEdit]) {
        let edits: [KeymapBlockEdit]
        do {
            edits = try plan()
        } catch let error as KeymapEditError {
            problem = (action, describe(error))
            return
        } catch {
            problem = (action, String(describing: error))
            return
        }
        Task {
            do {
                try await store.editKeyboard(edits)
            } catch {
                problem = (action, String(describing: error))
            }
        }
    }

    // MARK: Recording

    private func startRecording(_ new: Recording, anchor: CGRect) {
        closeRecording()
        if actions.menu != nil { actions.menu = nil }
        bubbleAnchor = anchor
        recording = new
        ShortcutRecording.shared.isRecording = true
    }

    /// Ends recording, whatever ended it (a key, a button, a click outside, the window losing focus, the page going), and
    /// sets the keys the bubble shows when they can be set and it wasn't canceled. Without a connection the edit fails, and its row says so.
    private func closeRecording(_ closing: Closing = .plain) {
        guard let closed = recording else { return }
        let outcome = verdict(closed).outcome(of: closing)
        if let id = closed.menuID, actions.menu?.id == id { actions.menu = nil }
        recording = nil
        ShortcutRecording.shared.isRecording = false
        switch outcome {
        case .unchanged: break
        case .set(let sequence, let choice):
            // The shortcut it already has: nothing to write.
            if closed.replacing?.sequence == sequence { return }
            send(closed.action) {
                try editor.record(
                    sequence, for: closed.action, in: closed.context, replacing: closed.replacing, choice: choice)
            }
        }
    }

    /// A key while the bubble records (`ShortcutRecorder`): ↩, Esc, and ⌘W close it, any other key is the next chord; in
    /// a conflict, ⌘↩ swaps and ⌥↩ replaces. With literal on, every key is a chord.
    private func take(_ chord: KeyChord) {
        guard var current = recording else { return }
        if case .commands = current.recorder.mode, case .conflict(_, let swapOffered) = verdict(current).kind {
            if chord == KeyChord(.return, [.command]), swapOffered {
                closeRecording(.swap)
                return
            }
            if chord == KeyChord(.return, [.option]) {
                closeRecording(.replace)
                return
            }
        }
        switch current.recorder.press(chord) {
        case .recorded, .full, .deleted:
            recording?.recorder = current.recorder
        case .close:
            closeRecording()
        }
    }

    /// How the bubble closes: with a conflict's answer or without one, or canceled.
    enum Closing {
        case plain, swap, replace, cancel
    }

    /// What closing the bubble does to the shortcut.
    enum Outcome: Equatable {
        case unchanged
        case set(KeySequence, KeymapConflictChoice?)
    }

    /// What the keys typed would do, with what each choice records.
    struct Verdict {
        let kind: ShortcutVerdict
        /// The keys typed; nil before any.
        let sequence: KeySequence?
        /// The other actions' bindings in a conflict.
        let places: [KeymapPlace]

        /// Keys that can be set are, unless the bubble was canceled; a conflict needs its answer.
        func outcome(of closing: Closing) -> Outcome {
            guard let sequence else { return .unchanged }
            switch (kind, closing) {
            case (.ready, .plain): return .set(sequence, nil)
            case (.conflict, .replace): return .set(sequence, .replace(places))
            case (.conflict(_, swap: true), .swap):
                return places.first.map { .set(sequence, .swap($0)) } ?? .unchanged
            case (.waiting, _), (.refused, _), (.ready, .swap), (.ready, .replace), (.ready, .cancel),
                (.conflict, .plain), (.conflict, .cancel), (.conflict(_, swap: false), .swap):
                return .unchanged
            }
        }
    }

    private func verdict(_ pending: Recording) -> Verdict {
        guard let sequence = pending.recorder.sequence else {
            return Verdict(kind: .waiting, sequence: nil, places: [])
        }
        let action = pending.action
        if pending.replacing?.sequence == sequence {
            return Verdict(kind: .ready(note: "It's this shortcut already"), sequence: sequence, places: [])
        }
        let check = editor.check(sequence, for: action, in: pending.context, replacing: pending.replacing)
        switch check {
        case .ok:
            // Shadowing says so, as the field will once it's set; nothing to resolve.
            let shadow = editor.shadows(sequence, for: action, in: pending.context, replacing: pending.replacing).first
            let note = shadow.map { KeyboardRow.describe($0, for: action, flags: store.flagKinds) }
            return Verdict(kind: .ready(note: note), sequence: sequence, places: [])
        case .systemKey(let device):
            return Verdict(
                kind: .refused("\(Self.name(device)) keeps this shortcut for itself"), sequence: sequence, places: [])
        case .fieldKey(let use):
            return Verdict(kind: .refused(Self.describe(use)), sequence: sequence, places: [])
        case .outsideContext:
            return Verdict(
                kind: .refused("\(title(action)) doesn't work in \(pending.context.title)"), sequence: sequence,
                places: [])
        case .conflicts(let places, let device):
            let names = places.map { title($0.action) }.joined(separator: ", ")
            // One short line; the buttons say what each choice does. A device is named only when the key is taken on
            // one device and not this one.
            var question = "Used by \(names)"
            if device != store.device { question += " on \(Self.name(device))" }
            let swap =
                places.count == 1
                && pending.replacing.map {
                    editor.canSwap(sequence, for: action, in: pending.context, replacing: $0, with: places[0])
                } == true
            return Verdict(kind: .conflict(question, swap: swap), sequence: sequence, places: places)
        }
    }

    /// Where the bubble opens: above the field it records into, centered on it, as a window menu.
    @State private var bubbleAnchor: CGRect = .zero

    /// Shows the bubble for the recording (or refreshes it as keys and the verdict change).
    private func showBubble() {
        guard let current = recording else { return }
        let verdict = verdict(current)
        let literal = Binding<Bool>(
            get: { recording?.recorder.mode == .literal },
            set: { on in
                recording?.recorder.mode = on ? .literal : .commands
            })
        let bubble = PitonShortcutRecorder(
            title: title(current.action), context: current.context.title, chords: current.chords, verdict: verdict.kind,
            literal: literal,
            close: { closeRecording() },
            swap: { closeRecording(.swap) },
            replace: { closeRecording(.replace) },
            cancel: { closeRecording(.cancel) }
        )
        .environment(\.theme, theme)
        if let id = current.menuID, actions.menu?.id == id {
            // Same menu, new content: keep its id so the modal stack and the close hook stay.
            actions.menu = WindowMenu(
                id: id, anchor: bubbleAnchor, side: .above, alignment: .centered, content: AnyView(bubble))
        } else {
            let menu = WindowMenu(anchor: bubbleAnchor, side: .above, alignment: .centered, content: AnyView(bubble))
            recording?.menuID = menu.id
            actions.menu = menu
        }
    }

    /// The question when Reset's default is another action's now: Swap (when there's one other action and a shortcut
    /// being replaced to give it), Replace, or Cancel.
    private func ask(
        _ sequence: KeySequence, for action: AppAction, places: [KeymapPlace], device: ClientDevice,
        swapGives old: KeySequence?, replace: @escaping () -> Void, swap: @escaping (KeymapPlace) -> Void
    ) {
        let keys = KeyEquivalents.display(sequence)
        let names = places.map { place in
            place.context == action.context ? title(place.action) : "\(title(place.action)) (\(place.context.title))"
        }
        let question = places.count == 1 ? "\(keys) is \(title(places[0].action))'s" : "\(keys) is taken"
        var message = "\(keys) runs \(names.joined(separator: ", "))"
        // With All Devices, say which device it was found on: it may be one device's binding.
        switch keymapScope {
        case .allDevices: message += " on \(Self.name(device))"
        case .device: break
        }
        message += ". "
        if let old, places.count == 1 {
            message +=
                "Swap gives \(title(places[0].action)) \(KeyEquivalents.display(old)); Replace takes the key from it."
        } else {
            message += places.count == 1 ? "Replace takes the key from it." : "Replace takes the key from them."
        }
        let close = { actions.dialog = nil }
        var buttons: [DialogAction] = []
        if old != nil, places.count == 1 {
            buttons.append(
                DialogAction(title: "Swap", role: .accent) {
                    close()
                    swap(places[0])
                })
        }
        buttons.append(
            DialogAction(title: "Replace", role: .warning, primary: true) {
                close()
                replace()
            })
        actions.dialog = ModalDialog(
            PitonDialog(title: question, message: message, actions: buttons, content: EmptyView(), cancel: close),
            cancel: close)
    }

    // MARK: Words

    private func title(_ action: AppAction) -> String { action.title(store.flagKinds) }

    /// Why a key can't be a shortcut where a text field takes it: one plain sentence, whatever the key would do in the
    /// field (type, edit, move the cursor, close).
    static func describe(_ use: FieldUse) -> String {
        switch use {
        case .types, .edits, .moves, .dismisses: "You can't set this key here"
        }
    }

    /// A shortcut in the file that doesn't work as written, or works with a catch: the field's tooltip.
    static func describe(_ issue: KeymapIssue) -> String {
        switch issue {
        case .outsideContext: "Doesn't work: this action can't run here"
        case .systemKey: "Doesn't work: the system keeps this shortcut for itself"
        case .takesStandard(let name): "Replaces the Mac's \(name). Delete this shortcut to get \(name) back"
        case .fieldKey: "Doesn't work: this key can't be set here"
        case .prefixClash(let other):
            "Doesn't work: \(KeyEquivalents.display(other)) starts the same way and wins"
        }
    }

    private func describe(_ error: KeymapEditError) -> String {
        switch error {
        case .notHeld(let sequence, let context, let device):
            "Couldn't change \(KeyEquivalents.display(sequence)) in \(context.title) on \(Self.name(device)): a shortcut you wrote in config.client.toml overrides it."
        case .conflictRemains(let device):
            "Couldn't fix this on \(Self.name(device)): a shortcut you wrote in config.client.toml uses the same key."
        case .swapConflicts(let action, let device):
            "Swap would leave \(title(action)) with a key that's already used on \(Self.name(device)). Use Replace instead."
        }
    }

    static func name(_ device: ClientDevice) -> String {
        switch device {
        case .mac: "Mac"
        case .iphone: "iPhone"
        case .ipad: "iPad"
        }
    }
}

/// The page's shortcuts, worked out once for a keymap: the page draws again for every key typed in its search and for the
/// recorder, and only an edit changes them.
@MainActor
private final class KeptShortcuts {
    private var last: KeymapShortcuts?

    func shortcuts(of keymap: Keymap) -> KeymapShortcuts {
        // The defaults are the app's, so the file and the device say which keymap it is.
        if let last, last.keymap.device == keymap.device, last.keymap.file == keymap.file { return last }
        let new = KeymapShortcuts(keymap).listed()
        last = new
        return new
    }
}

/// Takes each chord pressed in its own window, and closes the recording when that window or the recorder
/// loses focus. On the Mac a local event monitor sees the key before the menus and the window's key monitor, so any
/// chord, ⌘W included, is recorded instead of acting; on iOS a focused view takes the presses (the app's shortcuts are
/// suspended meanwhile).
private struct ChordRecorder: View {
    let take: (KeyChord) -> Void
    let close: () -> Void
    #if os(macOS)
        @State private var monitor: Any?
        @State private var resign: NSObjectProtocol?
        @State private var window: NSWindow?
    #else
        @FocusState private var focused: Bool
    #endif

    var body: some View {
        #if os(macOS)
            WindowReader { window = $0 }
                .onChange(of: window) { _, window in start(in: window) }
                .onDisappear { stop() }
        #else
            Color.clear
                .focusable()
                .focused($focused)
                .onAppear { focused = true }
                .onChange(of: focused) { _, focused in
                    if !focused { close() }
                }
                .onKeyPress { press in
                    guard let chord = KeyChord(press) else { return .ignored }
                    take(chord)
                    return .handled
                }
        #endif
    }

    #if os(macOS)
        private func start(in window: NSWindow?) {
            stop()
            guard let window else { return }
            monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
                // Keys typed in another window are theirs.
                guard event.window === window, let chord = KeyEquivalents.chord(event) else { return event }
                take(chord)
                return nil
            }
            resign = NotificationCenter.default.addObserver(
                forName: NSWindow.didResignKeyNotification, object: window, queue: .main
            ) { _ in
                MainActor.assumeIsolated { close() }
            }
        }

        private func stop() {
            if let monitor { NSEvent.removeMonitor(monitor) }
            if let resign { NotificationCenter.default.removeObserver(resign) }
            monitor = nil
            resign = nil
        }
    #endif
}

#if os(macOS)
    /// Reports the window this view is in, once it's in one.
    private struct WindowReader: NSViewRepresentable {
        let found: (NSWindow?) -> Void

        init(_ found: @escaping (NSWindow?) -> Void) {
            self.found = found
        }

        func makeNSView(context: Context) -> NSView {
            let view = NSView()
            DispatchQueue.main.async { [weak view] in found(view?.window) }
            return view
        }

        func updateNSView(_ view: NSView, context: Context) {}
    }
#else
    extension KeyChord {
        /// A key press in a SwiftUI view on iOS: the US key that types its character.
        @MainActor init?(_ press: KeyPress) {
            var modifiers: Set<Modifier> = []
            if press.modifiers.contains(.control) { modifiers.insert(.control) }
            if press.modifiers.contains(.option) { modifiers.insert(.option) }
            if press.modifiers.contains(.shift) { modifiers.insert(.shift) }
            if press.modifiers.contains(.command) { modifiers.insert(.command) }
            if let named = KeyEquivalents.named.first(where: { $0.1 == press.key }) {
                self.init(named.0, modifiers)
            } else if let key = Key(usCharacter: press.key.character) {
                self.init(key, modifiers)
            } else {
                return nil
            }
        }
    }
#endif
