import PitonKit
import SwiftUI

/// Find in one conversation, for its bar and its list: what the user looks for (`ConversationFind`), asking the host as
/// it's typed, loading the conversation back to the match it goes to, and what the list marks (`RowMatches`). A search's
/// result is shown through it too: its message, with the words marked and no bar. The window's actions keep one per
/// conversation on screen (`ActionHandler.finder`), and the search view its own.
@MainActor
@Observable
final class FindBarModel {
    let session: SessionKey
    private let store: Store
    /// What it does now.
    private enum Mode {
        case closed
        /// The bar is open.
        case bar
        /// A search's result is shown, its words marked.
        case result
    }

    private var mode = Mode.closed
    /// Whether the bar is open.
    var isOpen: Bool {
        switch mode {
        case .bar: true
        case .closed, .result: false
        }
    }
    /// Whether matches are looked for or marked: with the bar, or around a search's result.
    var isActive: Bool {
        switch mode {
        case .bar, .result: true
        case .closed: false
        }
    }
    private(set) var find = ConversationFind()
    /// What the list marks.
    private(set) var matches: RowMatches?
    /// Hears which item the list goes to, once it's loaded.
    @ObservationIgnored var arriving: @MainActor (ItemID) -> Void = { _ in }
    /// Grows each time the field is to take the focus: Find again while the bar is open.
    private(set) var focusRequests = 0
    /// It waits on the host: for the matches, or for the pages up to one.
    var isBusy: Bool {
        if case .searching = find.phase { return true }
        return loading
    }
    private var loading = false
    private var visits = 0
    private var looking: Task<Void, Never>?
    /// Messages arrived while the host was asked: it's asked again once it answers.
    private var arrived = false
    /// Which reply may land: a text's matches, and a match's pages.
    private let looks = Generation()
    private let loads = Generation()

    init(store: Store, session: SessionKey) {
        self.store = store
        self.session = session
    }

    var text: String {
        get { find.text }
        set {
            guard newValue != find.text else { return }
            if find.type(newValue) {
                look(after: .milliseconds(150), goes: true)
            } else {
                stop()
                matches = nil
            }
        }
    }

    func open() {
        if !isOpen {
            close()
            mode = .bar
        }
        focusRequests += 1
    }

    func close() {
        stop()
        mode = .closed
        find = ConversationFind()
        matches = nil
    }

    /// To the match after the current one, or before it.
    func step(forward: Bool) {
        if find.step(forward: forward) { go() }
    }

    /// Messages arrived in the conversation: the text is looked for again, and the list stays where it is. A search the
    /// host hasn't answered yet goes on first, however often messages arrive.
    func messagesArrived() {
        guard isActive else { return }
        arrived = true
        lookAgain()
    }

    private func lookAgain() {
        guard arrived, find.again() else { return }
        look(after: .milliseconds(500), goes: false)
    }

    /// Shows a search's result: `message` in this conversation, the `words` marked in it and in the conversation's other
    /// messages that have them all, which the steps go through. `missing` hears when the conversation doesn't have it any
    /// more, or it can't be read.
    func show(_ message: MessageRef, words: [String], missing: @escaping @MainActor (String) -> Void) {
        close()
        mode = .result
        find.look(for: words)
        let ticket = loads.begin()
        loading = true
        looking = Task {
            let failure: String
            do {
                // Its screen has only just asked for the conversation.
                try await store.shown(session)
                let item = try await store.locate(session, message)
                let loaded = if let item { try await store.load(session, through: item) } else { false }
                let found = try await store.find(session, .words(words))
                guard loads.isCurrent(ticket) else { return }
                if let item, loaded {
                    loading = false
                    find.answered(found, at: item)
                    visits += 1
                    mark()
                    lookAgain()
                    return
                }
                failure = "The session doesn't have this message any more: it went back to an earlier point since."
            } catch {
                guard loads.isCurrent(ticket) else { return }
                failure = String(describing: error)
            }
            close()
            missing(failure)
        }
    }

    private func look(after pause: Duration, goes: Bool) {
        guard let sought = find.sought else { return }
        looking?.cancel()
        arrived = false
        let ticket = looks.begin()
        looking = Task {
            try? await Task.sleep(for: pause)
            guard !Task.isCancelled else { return }
            do {
                let items = try await store.find(session, sought)
                guard looks.isCurrent(ticket) else { return }
                find.answered(items)
            } catch {
                guard looks.isCurrent(ticket) else { return }
                find.failed(String(describing: error))
            }
            if goes { go() } else { mark() }
            lookAgain()
        }
    }

    /// Marks the matches, and has the list go to the current one once it's loaded.
    private func go() {
        mark()
        guard let place = find.matches?.place else { return }
        let ticket = loads.begin()
        loading = true
        Task {
            let loaded = (try? await store.load(session, through: place.item)) ?? false
            guard loads.isCurrent(ticket) else { return }
            loading = false
            guard loaded else { return }
            visits += 1
            mark()
            arriving(place.item)
        }
    }

    private func mark() {
        guard let sought = find.sought else { return }
        matches = find.matches.map { found in
            RowMatches(
                matcher: sought, items: Set(found.items.map(\.item)), current: found.place, visits: visits)
        }
    }

    /// Nothing in flight lands any more.
    private func stop() {
        looking?.cancel()
        arrived = false
        looks.end()
        loads.end()
        loading = false
    }
}

/// The find bar, right over a conversation's prompt box: the text, which match is the current one, and the buttons for
/// the ones around it. ↩ goes up from the newest match, ⇧↩ down (the keymap's `find_bar` context).
struct FindBar: View {
    @Bindable var model: FindBarModel
    @FocusState private var focused: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions
    @Environment(\.inModal) private var inModal

    var body: some View {
        HStack(spacing: theme.space.s) {
            PitonSearchField(placeholder: "Find in session", text: $model.text, focus: $focused, equals: true)
                .searchText()
                // The on-screen keyboard's key; a hardware one's is the keymap's.
                .onSubmit { model.step(forward: false) }
            if model.isBusy {
                PitonSpinner(.inline, tone: .accent, label: "Searching")
            }
            if let summary = model.find.summary {
                Text(summary)
                    .font(typography.data(.caption).monospacedDigit())
                    .foregroundStyle(theme.dim)
                    .lineLimit(1)
                    .layoutPriority(1)
            }
            HStack(spacing: theme.space.xs) {
                button("Previous Match", "chevron.up", .findPrevious) { model.step(forward: false) }
                    .disabled(model.find.matches == nil)
                button("Next Match", "chevron.down", .findNext) { model.step(forward: true) }
                    .disabled(model.find.matches == nil)
                button("Close", "xmark", .closeFind) { model.close() }
            }
        }
        .padding(.leading, theme.space.m)
        .padding(.trailing, theme.space.s)
        .padding(.vertical, theme.space.s)
        .pitonShape(.l, fill: theme.overlay, border: theme.hairline)
        .keymapContext(.findBar)
        .onChange(of: model.focusRequests, initial: true) {
            Task {
                // The field joins the window a moment after it appears.
                await Task.yield()
                focused = true
            }
        }
        // It's in the prompt box's area: its field leaves the focus and has it again with that, and a click brings it.
        .onChange(of: actions.focusedArea(in: inModal) == .prompt) { _, has in focused = has }
        .onChange(of: focused) { _, now in
            if now, actions.focusedArea(in: inModal) != .prompt { actions.focus(.prompt, in: inModal) }
        }
    }

    private func button(_ title: String, _ symbol: String, _ action: AppAction, run: @escaping () -> Void) -> some View
    {
        FindButton(title: title, symbol: symbol, action: action, run: run)
    }
}

/// A button of the find bar or the search view: its tooltip has the key that does it.
struct FindButton: View {
    let title: String
    let symbol: String
    let action: AppAction
    let run: () -> Void
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        let chord = actions.keymap.menuChord(for: action, on: KeymapContext.findBar.path)
        Button(title, systemImage: symbol, action: run)
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .focusable(false)
            .pitonTooltip(chord.map { "\(title) (\(KeyEquivalents.display($0)))" } ?? title, tap: .containerTaps)
    }
}

extension View {
    /// A field for text to look for: taken as typed, its keyboard's key a search's.
    @ViewBuilder func searchText() -> some View {
        #if os(macOS)
            self
        #else
            textInputAutocapitalization(.never).autocorrectionDisabled().submitLabel(.search)
        #endif
    }
}
