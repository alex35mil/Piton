import PitonKit
import SwiftUI

/// Every session grouped by project (its workers under it), in an order that never follows state (`Store.projects`), with
/// a button to start one. Each project's header counts its sessions waiting on the user, per reason. Cards are normal or
/// compact as `[workspace.session_list] cards` says for this device. A project's stopped sessions fold
/// under one row, but the flagged ones, which the user means to come back to; its history (every stopped conversation, pi's own files included) is in the project's menu.
struct SessionListView: View {
    @Bindable var store: Store
    @Binding var selected: SessionScreen?
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.scrollAnimates) private var scrollAnimates
    /// The project whose history is open.
    @State private var history: ProjectGroup?

    init(store: Store, selected: Binding<SessionScreen?>) {
        self.store = store
        self._selected = selected
    }

    /// How much each card shows on this device.
    private var cards: SessionCards { LayoutPreferences().sessionCards(store.daemon) }

    /// The selected session's key.
    private var selection: SessionKey? {
        if case .session(let key) = selected { key } else { nil }
    }

    /// The selected chat's id.
    private var chatSelection: ChatID? {
        if case .chat(let chat) = selected { chat } else { nil }
    }

    public var body: some View {
        let outlined = actions.outlinedRow
        ScrollViewReader { proxy in
            container {
                if let app = store.appChat {
                    chatRow(app).listRowStyle()
                        .swipeActions(edge: .leading) { unreadAction(app.session) }
                        .id(Self.appChatID)
                }
                if store.sessions.isEmpty && store.drafts.isEmpty && store.projects.isEmpty {
                    PitonEmptyState(emptyTitle, systemImage: "terminal", hint: emptyDescription)
                        .listRowBackground(Color.clear)
                        .listRowSeparator(.hidden)
                }
                ForEach(store.projects) { project in
                    // An ordinary, nonselectable header row: native Section chrome adds another divider and its own
                    // platform-dependent spacing on top of ours.
                    ProjectHeader(project: project) { anchor in projectMenu(project, anchor) }
                        .listRowStyle()
                        .selectionDisabled()
                    // The project's chat, its threads under it (a stopped one is in History once it's read, unless it's
                    // flagged).
                    ForEach(project.chatLines(\.showsUnderChat)) { line in groupLine(line) }
                    ForEach(project.drafts) { draft in draftRow(draft) }
                    let stopped = project.sessions.filter(\.folds)
                    ForEach(actions.shownRows(in: project)) { projectRow in
                        switch projectRow {
                        case .session(let session): row(session)
                        case .group(let group):
                            // One list row per item, so each card has its own menu, swipe actions, and selection.
                            ForEach(group.lines) { line in groupLine(line) }
                        }
                    }
                    if !stopped.isEmpty {
                        StoppedToggle(
                            count: stopped.count, unread: stopped.count(where: \.unread),
                            unfolded: actions.unfoldedProjects.contains(project.path)
                        ) {
                            actions.toggleStopped(in: project.path)
                        }
                        .listRowStyle()
                        .selectionDisabled()
                    }
                }
            }
            // Its bindings while focus is in the list.
            .keymapContext(.sessionList)
            // Room after the last row, so it doesn't sit on the list's bottom edge.
            .contentMargins(.bottom, theme.space.l, for: .scrollContent)
            // No scroll bar, as the conversation and the session's widgets: with a mouse connected the Mac's scroll bars are
            // always shown and take room.
            .scrollIndicators(.never)
            // Where the keys that scroll it find its scroll view.
            .background(KeyScrollAnchor(scroller: actions.sidebar))
            .background(GridBackground())
            #if os(macOS)
                .onChange(of: selection) { _, key in
                    guard let key else { return }
                    actions.sidebar.stop()
                    withScrollAnimation(scrollAnimates) { proxy.scrollTo(ProjectRow.id(ofSession: key)) }
                }
            #endif
            // The one the keys are on comes into view.
            .onChange(of: outlined.flatMap(rowID)) { _, id in
                guard let id else { return }
                actions.sidebar.stop()
                withScrollAnimation(scrollAnimates) { proxy.scrollTo(id) }
            }
        }
        .environment(\.outlinedRow, outlined)
        .sheet(item: $history) { project in
            ProjectHistoryView(store: store, project: project.path, name: project.name) { shown in
                history = nil
                if let shown { selected = shown }
            }
            .modalKeys()
        }
        .modalDismissal(isPresented: history != nil) { history = nil }
        .barTitle("Sessions", phone: .large)
        #if os(iOS)
            // On the Mac, New Session is the window's own top row (`RootView`): the window has no toolbar. On iOS the
            // bar's buttons are Piton's glyphs, without the glass the bar would draw behind them. One item, so they sit
            // at Piton's spacing, not the bar's between items; in the bar itself, where the glyphs show (a secondary
            // action can go to the bar's overflow menu).
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    HStack(spacing: theme.space.xs) {
                        Button("Search Sessions", systemImage: "magnifyingglass") {
                            actions.perform(.searchSessions, on: Self.path)
                        }
                        .disabled(!actions.canRun(.searchSessions, on: Self.path))
                        // The palette without a keyboard.
                        Button("Command Palette", systemImage: "command") {
                            actions.perform(.openCommandPalette, on: Self.path)
                        }
                        Button("New Session", systemImage: "plus") { actions.perform(.startSession, on: Self.path) }
                        .disabled(!actions.canRun(.startSession, on: Self.path))
                    }
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                }
                .sharedBackgroundVisibility(.hidden)
            }
        #endif
    }

    /// What the list scrolls to for a row: its `ForEach`'s id.
    private func rowID(_ row: SessionScreen) -> String? {
        switch row {
        case .session(let key): return ProjectRow.id(ofSession: key)
        case .newSession(let prompt): return prompt.id
        case .chat(let chat):
            if chat == store.appChat?.chat { return Self.appChatID }
            for project in store.projects {
                let grouped = project.rows.flatMap { row in
                    switch row {
                    case .session: [GroupLine]()
                    case .group(let group): group.lines
                    }
                }
                let line = (project.chatLines(\.showsUnderChat) + grouped).first { line in
                    line.listRow.map { $0.isSame(as: row) } ?? false
                }
                if let line { return line.id }
            }
            return nil
        case .past: return nil
        }
    }

    /// The Assistant's row, which is in no `ForEach`.
    private static let appChatID = "app-chat"

    /// The list's buttons run in its context.
    private static let path = KeymapContext.sessionList.path

    /// What holds the rows. On touch the native list: its row selection (a tap that turns into a scroll cancels), swipe
    /// actions, and long-press menus. On the Mac a plain stack in a scroll view: each card is its own view, so a
    /// right-click and the menu's outline are the card's (a list row's cell was bigger than the card, and took a
    /// right-click beside it), and a group's hairlines run unbroken between rows (the table spaced its cells apart). The
    /// rows are the same; the list-only modifiers on them (`listRow*`, `swipeActions`, `selectionDisabled`, `tag`) do
    /// nothing in the stack. A row's only identity is its `ForEach` id: with an `.id` of its own too, the stack keeps the
    /// old view, never updated, when the row moves into or out of a group.
    @ViewBuilder private func container<Rows: View>(@ViewBuilder _ rows: () -> Rows) -> some View {
        #if os(macOS)
            // A plain stack takes no keyboard focus on a click (a `List`'s table did): the prompt box keeps its caret.
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) { rows() }
            }
        #else
            List(selection: nativeSelection) { rows() }
                .listStyle(.plain)
                .environment(\.defaultMinListRowHeight, 0)
                .scrollContentBackground(.hidden)
        #endif
    }

    /// A row's identity in the native list: a session, a chat, or a draft.
    enum RowKey: Hashable {
        case session(SessionKey)
        case chat(ChatID)
        case draft(String)
    }

    /// iPhone uses List selection to navigate the split view: it's `selected` itself, so a selection made elsewhere (the
    /// new-session picker, History, a submitted prompt) navigates too. On the Mac, plain buttons update our selection
    /// without opting into the native blue row highlight; the card's border is the selection indicator.
    private var nativeSelection: Binding<RowKey?>? {
        #if os(macOS)
            nil
        #else
            Binding(
                get: {
                    switch selected {
                    case .session(let key)?: .session(key)
                    case .chat(let chat)?: .chat(chat)
                    case .newSession(let prompt)?: .draft(prompt.id)
                    case .past?, nil: nil
                    }
                },
                set: { key in
                    switch key {
                    case .session(let session)?: selected = .session(session)
                    case .chat(let chat)?: selected = .chat(chat)
                    case .draft(let key)?:
                        // The open prompt's own row keeps its unsaved state; another draft opens from the host's copy.
                        if case .newSession(let prompt)? = selected, prompt.id == key { return }
                        if let draft = store.drafts.first(where: { $0.key == key }),
                            let prompt = NewPrompt(draft: draft)
                        {
                            selected = .newSession(prompt)
                        }
                    case nil: selected = nil
                    }
                })
        #endif
    }

    /// A session not created yet: its first line, where it'll run, and a menu to delete it.
    private func draftRow(_ draft: Draft) -> some View {
        let isSelected: Bool = {
            if case .newSession(let prompt) = selected { prompt.id == draft.key } else { false }
        }()
        return Group {
            #if os(macOS)
                Button {
                    if let prompt = NewPrompt(draft: draft) { selected = .newSession(prompt) }
                } label: {
                    DraftCard(draft: draft, selected: isSelected, cards: cards)
                }
                .buttonStyle(.plain)
            #else
                DraftCard(draft: draft, selected: isSelected, cards: cards).tag(RowKey.draft(draft.key))
            #endif
        }
        .modifier(RowOutline(row: NewPrompt(draft: draft).map(SessionScreen.newSession)))
        .contextMenu {
            Button("Delete Draft", systemImage: "trash", role: .destructive) {
                Task {
                    _ = try? await store.saveDraft(
                        key: draft.key, target: draft.target, text: "", at: UInt64(Date().timeIntervalSince1970 * 1000))
                    if isSelected { selected = nil }
                }
            }
        }
        .cardMenuPreview(cardShape)
        .listRowStyle()
    }

    private func row(_ session: SessionEntry) -> some View {
        card(session)
            .listRowStyle()
            .swipeActions(edge: .trailing) { stopAction(session) }
            .swipeActions(edge: .leading) { unreadAction(session) }
    }

    /// A swipe's Mark as Unread, for a session or a chat's.
    @ViewBuilder private func unreadAction(_ session: SessionEntry?) -> some View {
        if let session, !session.unread {
            Button("Unread", systemImage: "bell.badge") { actions.markUnread(session.key) }
                .tint(theme.color("unread.background"))
        }
    }

    /// A swipe's Stop, for a live session.
    @ViewBuilder private func stopAction(_ session: SessionEntry) -> some View {
        if session.live != nil {
            Button("Stop", systemImage: "xmark") { actions.confirmStop(session) }
                .tint(theme.danger.fg)
        }
    }

    /// One row of a parent's group: its head (the parent's chat, or a header), or one of its sessions, indented by its
    /// depth with the groups' hairlines beside it (`GroupRails`). Each is a list row of its own: a card's menu, swipe
    /// actions, and selection are the card's.
    @ViewBuilder private func groupLine(_ line: GroupLine) -> some View {
        switch line.item {
        case .chat(let chat, _):
            chatRow(chat)
                .groupRails(line)
                .listRowStyle(ListRowSpacing(line))
                .swipeActions(edge: .leading) { unreadAction(chat.session) }
        case .projectChat(let chat):
            // Alone, it keeps the spacing it has as the project's first row.
            if line.opensGroup {
                chatRow(chat)
                    .groupRails(line)
                    .listRowStyle(ListRowSpacing(line))
                    .swipeActions(edge: .leading) { unreadAction(chat.session) }
            } else {
                chatRow(chat).listRowStyle()
                    .swipeActions(edge: .leading) { unreadAction(chat.session) }
            }
        case .header(let parent):
            ParentHeader(parent: parent)
                .groupRails(line)
                .listRowStyle(ListRowSpacing(line))
                .selectionDisabled()
        case .session(let session):
            card(session)
                .groupRails(line)
                .listRowStyle(ListRowSpacing(line))
                .swipeActions(edge: .trailing) { stopAction(session) }
                .swipeActions(edge: .leading) { unreadAction(session) }
        }
    }

    /// The shape a long press lifts and a right-click outlines: the card's own, not the row around it.
    private var cardShape: PitonShape { PitonShape(.l, in: theme) }

    /// A chat's row, selecting it: a button on the Mac; on touch the native list's row selection (it cancels when the
    /// finger moves, where a button would fire).
    private func chatRow(_ chat: ChatEntry) -> some View {
        Group {
            #if os(macOS)
                Button {
                    selected = .chat(chat.chat)
                } label: {
                    ChatRow(chat: chat, selected: chatSelection == chat.chat)
                }
                .buttonStyle(.plain)
            #else
                ChatRow(chat: chat, selected: chatSelection == chat.chat).tag(RowKey.chat(chat.chat))
            #endif
        }
        .modifier(RowOutline(row: .chat(chat.chat)))
        .contextMenu { SessionMenuItems(target: .chat(chat.chat)) }
        .cardMenuPreview(cardShape)
    }

    /// A session's card, selecting it: a button on the Mac; on touch the native list's row selection (it cancels when
    /// the finger moves, where a button would fire).
    private func card(_ session: SessionEntry) -> some View {
        Group {
            #if os(macOS)
                Button {
                    selected = .session(session.key)
                } label: {
                    SessionCard(session: session, selected: selection == session.key, cards: cards)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(selection == session.key ? .isSelected : [])
            #else
                SessionCard(session: session, selected: selection == session.key, cards: cards)
                    .tag(RowKey.session(session.key))
            #endif
        }
        .modifier(RowOutline(row: .session(session.key)))
        .contextMenu { SessionMenuItems(target: .session(session.key)) }
        .cardMenuPreview(cardShape)
    }

    /// A project's menu under its `…`: a new session there, and its history.
    private func projectMenu(_ project: ProjectGroup, _ anchor: CGRect) {
        let entries = [
            MenuEntry(id: "new", title: "New Session", systemImage: "plus") { actions.create(in: project.path) },
            MenuEntry(id: "history", title: "History\u{2026}", systemImage: "clock.arrow.circlepath") {
                history = project
            },
        ]
        actions.menu = WindowMenu(
            anchor: anchor, side: .below,
            content: AnyView(PitonMenuList(entries: entries, close: { actions.menu = nil })))
    }

    private var emptyTitle: String {
        switch store.link {
        case .connected: "No sessions"
        case .offline, .connecting, .unresponsive, .retrying: "Not connected"
        }
    }

    private var emptyDescription: String {
        switch store.link {
        case .connected: "Start one here, or with :Pi in Neovim."
        case .offline: "No network."
        case .connecting: "Connecting to Piton on \(store.endpoint.label)…"
        case .unresponsive: "Piton on \(store.endpoint.label) isn't answering…"
        case .retrying(let error, _, _): error
        }
    }
}

extension EnvironmentValues {
    /// The row the keys are on (`ActionHandler.outlinedRow`).
    @Entry fileprivate var outlinedRow: SessionScreen?
}

/// Outlines a row's card while the keys are on it: apart from the open one's look, which it may have too.
private struct RowOutline: ViewModifier {
    let row: SessionScreen?
    @Environment(\.outlinedRow) private var outlined

    func body(content: Content) -> some View {
        content.tileFocus(outlined.map { $0.isSame(as: row) } ?? false)
    }
}

extension View {
    /// On touch, a long press lifts `shape` (the card), not the row around it. The Mac's menu outlines its row: it has
    /// no preview shape.
    @ViewBuilder fileprivate func cardMenuPreview(_ shape: PitonShape) -> some View {
        #if os(macOS)
            self
        #else
            contentShape(.contextMenuPreview, shape)
        #endif
    }

    /// A row on the grid: no system background or separator, inset from the column's edges and the rows around it (in
    /// the native list, its row insets; in the Mac's stack, its padding). Between ordinary rows, 8 pt (4 each side);
    /// inside a group, 4 pt (its rows hold together); after a group's last row, 8 pt again.
    fileprivate func listRowStyle(_ spacing: ListRowSpacing = .row) -> some View {
        let insets =
            switch spacing {
            case .row: EdgeInsets(top: 4, leading: 12, bottom: 4, trailing: 12)
            case .inGroup: EdgeInsets(top: 4, leading: 12, bottom: 0, trailing: 12)
            case .closingGroup: EdgeInsets(top: 4, leading: 12, bottom: 4, trailing: 12)
            }
        #if os(macOS)
            return padding(insets)
        #else
            return
                self
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
                .listRowInsets(insets)
        #endif
    }
}

/// How a session list row is spaced from the next: an ordinary row, a row inside a group (closer to the next, which is
/// its group's too), or a group's last row (spaced as an ordinary row from what follows).
enum ListRowSpacing {
    case row, inGroup, closingGroup

    init(_ line: GroupLine) {
        self = line.closesGroup ? .closingGroup : .inGroup
    }
}

/// A project's name and session count, above its sessions, with its menu: new sessions there, and its history.
struct ProjectHeader: View {
    @Environment(\.theme) private var theme
    let project: ProjectGroup
    /// Opens the project's menu under the given frame.
    let menu: (CGRect) -> Void
    @State private var frame: CGRect = .zero
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(spacing: 8) {
            Rectangle().fill(theme.accent.fg).frame(width: theme.markerWidth, height: theme.space.m)
            SectionLabel(project.name, color: theme.text)
            UnreadCount(count: project.unread)
            // The order doesn't show what waits on the user: these do, one per reason, in its status dot's color.
            let waiting = project.waiting
            if waiting.needsInput > 0 {
                PitonBadge("\(waiting.needsInput)", role: .warning)
                    .accessibilityLabel("\(waiting.needsInput) need input")
            }
            if waiting.failed > 0 {
                PitonBadge("\(waiting.failed)", role: .danger)
                    .accessibilityLabel("\(waiting.failed) failed")
            }
            Rectangle().fill(theme.hairline).frame(height: 1)
            Text("\(project.sessionCount)")
                .font(typography.data(.label))
                .foregroundStyle(theme.dim)
            Button {
                menu(frame)
            } label: {
                Label("\(project.name) menu", systemImage: "ellipsis")
            }
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .focusable(false)
            .fixedSize()
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                frame = $0
            }
            .glyphEdge()
        }
        .padding(.top, 16)
        .padding(.bottom, 4)
        .accessibilityAddTraits(.isHeader)
    }
}

/// The fold for a project's stopped sessions.
struct StoppedToggle: View {
    @Environment(\.theme) private var theme
    let count: Int
    /// How many of them are unread: shown while they're folded away.
    let unread: Int
    let unfolded: Bool
    let toggle: () -> Void
    @Environment(\.typography) private var typography

    var body: some View {
        Button(action: toggle) {
            HStack(spacing: 6) {
                Image(systemName: unfolded ? "chevron.down" : "chevron.right")
                Text(unfolded ? "Hide stopped" : "\(count) stopped")
                if !unfolded { UnreadCount(count: unread) }
            }
            .font(typography.data(.caption))
            .foregroundStyle(theme.dim)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

struct StatusDot: View {
    @Environment(\.theme) private var theme
    @Environment(\.statusLabels) private var labels
    let state: SessionState

    var body: some View {
        PitonStatusDot(color: theme.state(state), label: labels.word(state), mark: mark)
            .frame(width: PitonStatusDot.markWidth)
    }

    /// An idle agent is paused: its pi runs, and it waits for the next message.
    private var mark: PitonStatusDot.Mark {
        switch state {
        case .live(let live):
            switch live.status {
            case .idle: .paused
            case .working, .needsInput, .stopping: .dot
            }
        case .creating, .failed, .stopped, .deleting, .deleteFailed, .clearFailed: .dot
        }
    }
}

extension SessionEntry {
    var isStopped: Bool {
        switch state {
        case .stopped: true
        case .creating, .live, .failed, .deleting, .deleteFailed, .clearFailed: false
        }
    }

    /// Whether it's behind its project's fold of stopped sessions: not while it's flagged, to come back to.
    var folds: Bool { isStopped && flag == nil }

    /// Whether a thread is listed under its project's chat: a stopped one only while it's unread or flagged, then it's in
    /// History.
    var showsUnderChat: Bool { !isStopped || unread || flag != nil }

    /// The title, else its prompt's first line, else "New session".
    var displayTitle: String {
        if let title { return title }
        return draft?.text.firstLine ?? "New session"
    }
}
