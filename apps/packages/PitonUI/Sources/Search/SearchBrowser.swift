import PitonKit
import SwiftUI

/// The search of every session (⇧⌘F): what was typed, what the host found, by session, and the result being read. It lives
/// as long as the window, so it comes back as it was left: its text, its result, its place in the list. The host searches
/// (`Store.searchSessions`) after a pause in the typing; the last results stay while the next search runs.
///
/// Keys: ↑↓ go through the results while the field keeps the focus, as in every picker, and Esc and ⌘W close the view, as
/// every modal. The rest are the keymap's, in the `search` context and its conversation's: ↩ opens the selected result in
/// the window, ⌘G and ⇧⌘G go through the matches in its conversation (the selection follows), the sidebar's keys
/// scroll the results, and the conversation's scroll it.
@MainActor
@Observable
final class SearchBrowserModel: OverlayKeys {
    /// The result being read: `finder` shows its message and marks the words.
    struct Reading {
        let result: SearchResult
        let finder: FindBarModel
    }

    enum Status: Equatable {
        /// Nothing to search for.
        case empty
        case searching
        case ready
        case failed(String)
    }

    /// Where a result is read: beside the list, or on a screen of its own over it (the iPhone, a narrow iPad window),
    /// which only a tap opens.
    enum Layout {
        case columns, stack
    }

    /// Its id in the window's modals: it takes keys only while it's the topmost.
    let modal = UUID()
    /// Its conversations' rows, apart from the window's: the same session may be on its own screen under it, at another
    /// width.
    let rows = ConversationRowCache()
    /// Scrolls the results for the keys.
    let list = KeyScroller()
    var layout = Layout.columns {
        didSet { if layout != oldValue, layout == .columns { read(selected) } }
    }
    private(set) var groups: [SearchGroup] = []
    /// There are more results than these, the newest.
    private(set) var more = false
    /// The host is still reading sessions, a first time or after it was away.
    private(set) var hostIsReading = false
    private(set) var status = Status.empty
    private(set) var selected: SearchResult?
    private(set) var reading: Reading?
    /// Why the selected result can't be shown.
    private(set) var problem: String?
    /// Grows each time the field is to take the focus.
    private(set) var focusRequests = 0

    private weak var handler: ActionHandler?
    private let store: Store
    private var query = ""
    private(set) var words: [String] = []
    private var searching: Task<Void, Never>?
    private var opening: Task<Void, Never>?
    private let searches = Generation()

    init(handler: ActionHandler) {
        self.handler = handler
        store = handler.store
    }

    var text = "" {
        didSet {
            let typed = text.trimmingCharacters(in: .whitespaces)
            guard typed != query else { return }
            query = typed
            search(after: .milliseconds(200))
        }
    }

    var results: [SearchResult] { groups.flatMap(\.results) }

    // MARK: Open and closed

    /// It comes on screen, or the field takes the focus back. What was found is searched again: more was said since.
    func appear() {
        focusRequests += 1
        guard !query.isEmpty else { return }
        search(after: .zero)
        switch layout {
        case .columns: read(selected)
        case .stack: break
        }
    }

    /// It goes off screen: nothing more is read, and what was found stays.
    func disappear() {
        searching?.cancel()
        searches.end()
        stopReading()
    }

    /// Shows the result being read in the window, the view closed.
    func open(_ result: SearchResult) {
        let words = words
        handler?.closeSearch()
        handler?.open(result, words: words)
    }

    /// Opens a part of the conversation being read in the window's Inspector: its session is on screen under it then.
    func inspect(_ subject: SessionInspector.Subject) {
        guard let result = reading?.result else { return }
        open(result)
        handler?.inspect(subject)
    }

    // MARK: Results

    func select(_ result: SearchResult) {
        guard result.id != selected?.id || reading == nil else { return }
        selected = result
        opening?.cancel()
        switch layout {
        case .stack: read(result)
        case .columns:
            // Held arrows pass results by: only the one they rest on is read.
            opening = Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(120))
                guard !Task.isCancelled, let self else { return }
                opening = nil
                read(result)
            }
        }
    }

    /// The narrow layout's way back to the list, which keeps its place.
    func stopReading() {
        opening?.cancel()
        opening = nil
        reading?.finder.close()
        reading = nil
        problem = nil
    }

    private func read(_ result: SearchResult?) {
        guard let result else { return stopReading() }
        problem = nil
        let finder: FindBarModel
        if let reading, reading.result.session == result.session {
            finder = reading.finder
        } else {
            reading?.finder.close()
            finder = FindBarModel(store: store, session: result.session)
            finder.arriving = { [weak self] in self?.follow(to: $0, in: result.session) }
        }
        reading = Reading(result: result, finder: finder)
        guard handler?.searchWatched != nil else {
            problem = "This session can't be read right now: it's starting, or being deleted."
            return
        }
        finder.show(result.message, words: words) { [weak self] why in self?.problem = why }
    }

    /// The conversation went to a match in `item`: its message's result is the selected one, when it's among them. Not once
    /// the user selected another, which is about to be read.
    private func follow(to item: ItemID, in session: SessionKey) {
        guard opening == nil, let reading, reading.result.session == session,
            let message = store.models[session]?.items.first(where: { $0.id == item })?.message,
            let result = results.first(where: { $0.session == session && $0.message == message })
        else { return }
        selected = result
        self.reading = Reading(result: result, finder: reading.finder)
    }

    private func move(by offset: Int) {
        let results = results
        guard !results.isEmpty else { return }
        let index = results.firstIndex { $0.id == selected?.id }
        select(results[index.map { min(max($0 + offset, 0), results.count - 1) } ?? 0])
    }

    // MARK: Searching

    private func search(after pause: Duration) {
        searching?.cancel()
        let ticket = searches.begin()
        let query = query
        guard !query.isEmpty else {
            show(SearchResults(results: [], words: [], more: false, reading: false))
            status = .empty
            return
        }
        status = .searching
        searching = Task {
            var pause = pause
            repeat {
                try? await Task.sleep(for: pause)
                guard !Task.isCancelled else { return }
                do {
                    let found = try await store.searchSessions(query)
                    guard searches.isCurrent(ticket) else { return }
                    show(found)
                    // Nothing yet of what's still being read: it goes on waiting.
                    status = found.reading && found.results.isEmpty ? .searching : .ready
                } catch {
                    guard searches.isCurrent(ticket) else { return }
                    status = .failed(String(describing: error))
                    return
                }
                pause = .seconds(1)
            } while hostIsReading
        }
    }

    /// The selected result stays selected while it's still found; otherwise the newest is.
    private func show(_ found: SearchResults) {
        let sameWords = found.words == words
        groups = found.groups
        words = found.words
        more = found.more
        hostIsReading = found.reading
        let results = results
        if let kept = results.first(where: { $0.id == selected?.id }) {
            selected = kept
            // The same message for other words: they're marked in it now.
            if !sameWords, reading != nil { read(kept) }
            if reading == nil, layout == .columns { read(kept) }
            return
        }
        selected = nil
        switch layout {
        case .columns:
            guard let first = results.first else { return stopReading() }
            selected = first
            read(first)
        // The conversation on its own screen stays: only the user leaves it.
        case .stack: break
        }
    }

    // MARK: Keys

    private static let moves = [KeyChord(.up), KeyChord(.down)]

    var chords: [KeyChord] {
        guard let handler else { return Self.moves }
        let bound = handler.keymap.active(on: handler.path).filter { binding in
            guard case .action(let action) = binding.binding else { return false }
            return Self.runs(action)
        }
        return Self.moves + bound.map(\.sequence.first).filter { !Self.moves.contains($0) }
    }

    func press(_ chord: KeyChord) -> Bool {
        switch chord {
        case KeyChord(.up): move(by: -1)
        case KeyChord(.down): move(by: 1)
        default:
            guard let handler, case .action(let action) = handler.keymap.resolve(KeySequence(chord), on: handler.path),
                Self.runs(action)
            else { return false }
            if handler.canRun(action, on: handler.path) {
                handler.perform(action)
            } else {
                return !action.passesThroughWhenUnavailable
            }
        }
        return true
    }

    /// Whether the keymap's `action` is this view's: its own, the conversation's, a step through the matches, or
    /// the sidebar's scrolling, which is the results' here. The rest
    /// of the window's wait until it's closed.
    private static func runs(_ action: AppAction) -> Bool {
        [.search, .conversation].contains(action.context)
            || [.findNext, .findPrevious, .scrollSidebarUp, .scrollSidebarDown].contains(action)
    }
}

/// The search view over the whole window: the field and the results at the left, by session, and the conversation of the
/// selected one at the right, at its message, only to be read. Narrow, the results alone, and the conversation on a screen
/// over them.
struct SearchBrowser: View {
    @Bindable var model: SearchBrowserModel
    let store: Store
    let close: () -> Void
    @FocusState private var focused: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.imageLibraries) private var images
    @Environment(ActionHandler.self) private var actions

    /// The narrowest window with room for the list beside a conversation.
    private static let columnsWidth: CGFloat = 700

    var body: some View {
        GeometryReader { geometry in
            Group {
                switch model.layout {
                case .columns: columns(width: geometry.size.width)
                case .stack: stack
                }
            }
            .onChange(of: geometry.size.width >= Self.columnsWidth, initial: true) { _, fits in
                model.layout = fits ? .columns : .stack
            }
        }
        .background(theme.base.ignoresSafeArea())
        .modalDismissal(isPresented: true, id: model.modal, close: close)
        .environment(\.inModal, model.modal)
        .environment(\.conversationRows, model.rows)
        .environment(\.openInspector, OpenInspector(model))
        .onChange(of: model.focusRequests) { focus() }
        .onAppear {
            model.appear()
            focus()
        }
        .onDisappear { model.disappear() }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Search Sessions")
        .accessibilityAddTraits(.isModal)
    }

    private func focus() {
        Task {
            // The field joins the window a moment after it appears.
            await Task.yield()
            focused = true
        }
    }

    // MARK: Side by side

    private func columns(width: CGFloat) -> some View {
        let list = min(420, max(280, width * 0.36))
        return VStack(spacing: 0) {
            bar(list: list)
            PitonDivider()
            HStack(spacing: 0) {
                VStack(spacing: 0) {
                    field
                    PitonDivider()
                    self.list
                }
                .frame(width: list)
                PitonDivider(axis: .vertical)
                reader.frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        #if os(macOS)
            // Its bar is the window's top row, level with the traffic lights.
            .ignoresSafeArea(.container, edges: .top)
        #endif
    }

    /// The way back over the list (`list`: its width), and the conversation's title and controls over the conversation.
    private func bar(list: CGFloat) -> some View {
        WindowHeader {
            HStack(spacing: theme.space.m) {
                Button("Close Search", systemImage: "chevron.left", action: close)
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .pitonTooltip("Close (\(KeyEquivalents.display(KeyChord(.escape))))", tap: .containerTaps)
                Text("Search Sessions")
                    .font(typography.content(.callout).weight(.semibold))
                    .foregroundStyle(theme.text)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.leading, Self.leading(theme))
            .frame(width: list)
            HStack(spacing: theme.space.m) {
                if let result = model.reading?.result {
                    VStack(alignment: .leading, spacing: 1) {
                        if let project = Self.project(result.project) {
                            Text(project).font(typography.content(.caption)).foregroundStyle(theme.dim)
                        }
                        Text(result.title ?? "Untitled")
                            .font(typography.content(.callout).weight(.semibold))
                            .foregroundStyle(theme.text)
                    }
                    .lineLimit(1)
                }
                Spacer(minLength: theme.space.m)
                matchControls
                openButton
            }
            .padding(.leading, theme.space.l)
            .padding(.trailing, theme.space.m)
        }
    }

    /// Past the traffic lights on the Mac.
    private static func leading(_ theme: Theme) -> CGFloat {
        #if os(macOS)
            WindowHeader<EmptyView>.trafficLightsWidth
        #else
            theme.space.m
        #endif
    }

    /// Which of the conversation's matches is the current one, and the ways to the others.
    @ViewBuilder private var matchControls: some View {
        if let finder = model.reading?.finder {
            HStack(spacing: theme.space.xs) {
                if finder.isBusy { PitonSpinner(.inline, tone: .accent, label: "Searching") }
                if let summary = finder.find.summary {
                    Text(summary)
                        .font(typography.data(.caption).monospacedDigit())
                        .foregroundStyle(theme.dim)
                        .lineLimit(1)
                }
                FindButton(title: "Previous Match", symbol: "chevron.up", action: .findPrevious) {
                    finder.step(forward: false)
                }
                .disabled(finder.find.matches == nil)
                FindButton(title: "Next Match", symbol: "chevron.down", action: .findNext) {
                    finder.step(forward: true)
                }
                .disabled(finder.find.matches == nil)
            }
            .fixedSize()
        }
    }

    @ViewBuilder private var openButton: some View {
        if let result = model.reading?.result {
            Button("Open") { model.open(result) }
                .buttonStyle(PitonButton(.filled, size: .s))
                .focusable(false)
                .pitonTooltip(
                    "Open in the window (\(KeyEquivalents.display(KeyChord(.return))))", tap: .containerTaps
                )
                .fixedSize()
        }
    }

    // MARK: One at a time

    private var stack: some View {
        NavigationStack {
            VStack(spacing: 0) {
                field
                PitonDivider()
                list
            }
            .background(GridBackground())
            .barTitle("Search", phone: .inline)
            .canvasBars()
            #if os(iOS)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        Button("Close", systemImage: "xmark", action: close)
                        .buttonStyle(PitonButton(.glyph, role: .quiet))
                    }
                    .sharedBackgroundVisibility(.hidden)
                }
            #endif
            .navigationDestination(
                isPresented: Binding(
                    get: { model.reading != nil }, set: { if !$0 { model.stopReading() } })
            ) {
                reader
                    .barTitle(model.reading?.result.title ?? "Untitled", phone: .inline)
                    .canvasBars()
                    #if os(iOS)
                        .toolbar {
                            ToolbarItem(placement: .primaryAction) { openButton }
                            .sharedBackgroundVisibility(.hidden)
                        }
                        .safeAreaInset(edge: .bottom) {
                            HStack {
                                Spacer()
                                matchControls
                            }
                            .padding(.horizontal, theme.space.l)
                            .padding(.vertical, theme.space.s)
                            .background(theme.base)
                        }
                    #endif
            }
        }
    }

    // MARK: Parts

    private var field: some View {
        PitonSearchField(
            placeholder: "Search messages in every session", text: $model.text, focus: $focused, equals: true
        )
        .searchText()
        .padding(theme.space.m)
    }

    private var list: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(model.groups) { group in
                        header(group)
                        ForEach(group.results) { row($0) }
                    }
                    footer
                }
                .padding(.bottom, theme.space.m)
            }
            // Behind the scroll view, not its content, whose middle may be off screen.
            .background(KeyScrollAnchor(scroller: model.list))
            .overlay { emptiness }
            .onChange(of: model.selected?.id) { _, id in proxy.scrollTo(id) }
            // Back where it was left.
            .onAppear { proxy.scrollTo(model.selected?.id, anchor: .center) }
        }
    }

    private func header(_ group: SearchGroup) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
            Text(group.title)
                .font(typography.content(.callout).weight(.semibold))
                .foregroundStyle(theme.text)
            if let project = Self.project(group.project) {
                Text(project).font(typography.data(.caption)).foregroundStyle(theme.dim)
            }
            Spacer(minLength: 0)
            Text("\(group.results.count)").font(typography.data(.caption)).foregroundStyle(theme.dim)
        }
        .lineLimit(1)
        .padding(.horizontal, theme.space.l)
        .padding(.top, theme.space.l)
        .padding(.bottom, theme.space.xs)
        .accessibilityAddTraits(.isHeader)
    }

    private func row(_ result: SearchResult) -> some View {
        Button {
            model.select(result)
        } label: {
            PitonRow(
                result.text,
                subtitle: "\(result.message.role.label) \u{00b7} \(MessageTime.header(result.message.at, now: .now))",
                selected: result.id == model.selected?.id, highlight: highlight(result)
            ) { EmptyView() }
            .titleLines(2)
        }
        .buttonStyle(.plain)
        // A click leaves the field the focus.
        .focusable(false)
        .id(result.id)
        #if os(macOS)
            // Beside the click, not instead of it: waiting for a second one would delay every selection.
            .simultaneousGesture(TapGesture(count: 2).onEnded { model.open(result) })
        #endif
    }

    /// The characters of the words in a result's text.
    private func highlight(_ result: SearchResult) -> [String.Index] {
        TextMatcher.words(model.words).ranges(in: result.text)
            .compactMap { Range($0, in: result.text) }
            .flatMap { Array(result.text[$0].indices) }
    }

    @ViewBuilder private var footer: some View {
        Group {
            if model.hostIsReading {
                Text("Reading older sessions\u{2026}")
            } else if model.more {
                Text("The newest \(model.results.count) results. More words narrow them down.")
            }
        }
        .font(typography.content(.caption))
        .foregroundStyle(theme.dim)
        .padding(.horizontal, theme.space.l)
        .padding(.top, theme.space.m)
    }

    /// What the list says instead of results.
    @ViewBuilder private var emptiness: some View {
        switch model.status {
        case .empty:
            PitonEmptyState(
                "Search what was said", symbol: .system("magnifyingglass"),
                hint: "Type words to find in your messages and the agents'.", size: .compact)
        case .searching:
            if model.groups.isEmpty { PitonSpinner(.standalone, tone: .accent, label: "Searching") }
        case .ready:
            if model.groups.isEmpty {
                PitonEmptyState("No messages with these words", symbol: .system("magnifyingglass"), size: .compact)
            }
        case .failed(let why):
            PitonBanner(why, role: .danger, style: .row).padding(theme.space.m)
        }
    }

    /// The conversation of the result being read.
    @ViewBuilder private var reader: some View {
        if let problem = model.problem {
            PitonEmptyState("Message can't be shown", symbol: .system("text.magnifyingglass"), hint: problem)
        } else if let reading = model.reading {
            GeometryReader { geometry in
                let width = min(geometry.size.width, CGFloat(LayoutPreferences().columnMaxWidth(store.daemon)))
                ConversationView(
                    store: store, session: reading.result.session, draft: nil, footer: .search(reading.finder),
                    images: images?.library(for: reading.result.session) ?? ImageLibrary(store: store)
                )
                .id(reading.result.session)
                .environment(
                    \.conversationColumn,
                    ConversationColumn(leading: (geometry.size.width - width) / 2, width: width)
                )
                // Room under the bar, where what scrolls up fades out, as under the window's heading.
                .fadesUnderHeading()
                .padding(.top, theme.space.l)
            }
            .background(GridBackground())
        } else {
            GridBackground()
        }
    }

    private static func project(_ path: String?) -> String? { path.map(SessionHeading.projectName) }
}

extension MessageRole {
    fileprivate var label: String {
        switch self {
        case .user: "You"
        case .agent: "Agent"
        }
    }
}
