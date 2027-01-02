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
        let outlined = PhysicalKeys.present ? actions.outlinedRow : nil
        let content = actions.sessionList
        filtered(
            ScrollViewReader { proxy in
                container {
                    if let problem = store.daemon?.backupProblem {
                        PitonBanner(problem, style: .row)
                            .listRowStyle()
                            .selectionDisabled()
                    }
                    if store.sessions.isEmpty && store.drafts.isEmpty && store.projects.isEmpty {
                        PitonEmptyState(emptyTitle, systemImage: "terminal", hint: emptyDescription)
                            .listRowBackground(Color.clear)
                            .listRowSeparator(.hidden)
                    }
                    if content.projects.isEmpty, content.filtered != nil {
                        NoMatches(text: actions.sessionFilter.filter.text) {
                            actions.sessionFilter.clear()
                        } search: { text in
                            actions.searchBrowser.text = text
                            actions.perform(.searchSessions, on: Self.path)
                        }
                        .listRowBackground(Color.clear)
                        .listRowSeparator(.hidden)
                        .selectionDisabled()
                    }
                    ForEach(content.projects) { project in
                        // An ordinary, nonselectable header row: native Section chrome adds another divider and its own
                        // platform-dependent spacing on top of ours.
                        ProjectHeader(project: project.group, filtered: project.filtered) { anchor in
                            projectMenu(project.group, anchor)
                        }
                        .listRowStyle()
                        .selectionDisabled()
                        ForEach(project.chatLines) { line in groupLine(line) }
                        ForEach(project.drafts) { draft in draftRow(draft) }
                        ForEach(project.rows) { projectRow in
                            switch projectRow {
                            case .session(let session): row(session)
                            case .group(_, let lines):
                                // One list row per item, so each card has its own menu, swipe actions, and selection.
                                ForEach(lines) { line in groupLine(line) }
                            }
                        }
                        if let fold = project.fold {
                            ListFold(
                                title: fold.unfolded ? "Hide stopped" : "\(fold.count) stopped",
                                unread: fold.unfolded ? 0 : fold.unread, unfolded: fold.unfolded
                            ) {
                                actions.toggleStopped(in: project.id)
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
                .onChange(of: outlined?.listRow.flatMap(content.id)) { _, id in
                    guard let id else { return }
                    actions.sidebar.stop()
                    withScrollAnimation(scrollAnimates) { proxy.scrollTo(id) }
                }
            }
        )
        // The open session began to match: it stays from then on.
        .onChange(of: selected?.listRow.map(content.matches), initial: true) { _, matches in
            if matches == true { actions.keepOpenRow() }
        }
        .environment(\.outlinedRow, outlined)
        .environment(\.sessionList, content)
        .sheet(item: $history) { project in
            ProjectHistoryView(store: store, project: project.id, name: project.name) { shown in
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
                        AssistantButton(store: store)
                        Button("New Session", systemImage: "plus") { actions.perform(.startSession, on: Self.path) }
                        .disabled(!actions.canRun(.startSession, on: Self.path))
                    }
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                }
                .sharedBackgroundVisibility(.hidden)
            }
        #endif
    }

    /// The list's buttons run in its context.
    private static let path = KeymapContext.sessionList.path

    /// The list under its filter's field; none while there's nothing to filter. On touch the list scrolls under it.
    @ViewBuilder private func filtered(_ list: some View) -> some View {
        let model = actions.sessionFilter
        if store.projects.isEmpty, !model.filter.isOn {
            list
        } else {
            #if os(macOS)
                VStack(spacing: 0) {
                    SessionFilterField(model: model)
                        // As far from what scrolls under it as from the sidebar's sides.
                        .padding(.bottom, SessionListInsets.side)
                    list
                }
                .background(GridBackground())
            #else
                list
                    // Part of the bar: what scrolls under it goes out of sight as it does under the title.
                    .safeAreaBar(edge: .top, spacing: 0) {
                        SessionFilterField(model: model)
                            .padding(.top, theme.space.xs)
                            .padding(.bottom, theme.space.s)
                    }
                    .overlay {
                        if model.presentation == .sheet, model.sheet == nil { SessionFilterPanel(model: model) }
                    }
                    .sheet(isPresented: Binding(get: { model.sheet != nil }, set: { if !$0 { model.closeDialog() } })) {
                        SessionFilterSheet(model: model)
                            .modalKeys()
                            // With the sheet, whose id it is: it goes as that does.
                            .modalDismissal(isPresented: true, id: model.sheetID) { model.closeDialog() }
                    }
            #endif
        }
    }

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

    /// iPhone uses List selection to navigate the split view: it's `selected` itself, so a selection made elsewhere (the
    /// new-session picker, History, a submitted prompt) navigates too. On the Mac, plain buttons update our selection
    /// without opting into the native blue row highlight; the card's border is the selection indicator.
    private var nativeSelection: Binding<SessionListRow?>? {
        #if os(macOS)
            nil
        #else
            Binding(
                get: { selected?.listRow },
                set: { key in
                    guard let key else {
                        selected = nil
                        return
                    }
                    // The open prompt's own row keeps its unsaved state; another draft opens from the host's copy.
                    guard key != selected?.listRow, let screen = actions.screen(of: key) else { return }
                    selected = screen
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
                DraftCard(draft: draft, selected: isSelected, cards: cards).tag(SessionListRow.draft(draft.key))
            #endif
        }
        .modifier(RowMatch(row: .draft(draft.key)))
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
        let coveredEnd = CoveredEnd(line: line, selection: selected?.listRow)
        switch line.item {
        case .chat(let chat, _):
            chatRow(chat)
                .modifier(coveredEnd)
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
                .modifier(coveredEnd)
                .groupRails(line)
                .listRowStyle(ListRowSpacing(line))
                .swipeActions(edge: .trailing) { stopAction(session) }
                .swipeActions(edge: .leading) { unreadAction(session) }
        case .covered(let session, let pile):
            coveredCard(session, in: pile)
                .modifier(coveredEnd)
                .groupRails(line)
                .listRowStyle(ListRowSpacing(line))
                .selectionDisabled()
                .swipeActions(edge: .trailing) { stopAction(session) }
                .swipeActions(edge: .leading) { unreadAction(session) }
        case .pile(let pile):
            ListFold(title: "Stack \(pile.sessions.count) shipped", unfolded: true) { actions.collapse(pile) }
                .padding(.vertical, theme.space.xs)
                .groupRails(line)
                .listRowStyle(ListRowSpacing(line))
                .selectionDisabled()
        }
    }

    /// A shipped session's card under the next one (`ActionHandler.press(covered:in:)`).
    private func coveredCard(_ session: SessionEntry, in pile: ShippedPile) -> some View {
        Button {
            actions.press(covered: session.key, in: pile)
        } label: {
            CoveredCard(session: session, selected: selection == session.key, place: actions.listPlace)
        }
        .buttonStyle(.plain)
        .modifier(RowOutline(row: .session(session.key)))
        .contextMenu { SessionMenuItems(target: .session(session.key)) }
        .cardMenuPreview(cardShape)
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
                    ChatRow(chat: chat, selected: chatSelection == chat.chat, cards: cards)
                }
                .buttonStyle(.plain)
            #else
                ChatRow(chat: chat, selected: chatSelection == chat.chat, cards: cards).tag(
                    SessionListRow.chat(chat.chat))
            #endif
        }
        .modifier(RowMatch(row: .chat(chat.chat)))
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
                    .tag(SessionListRow.session(session.key))
            #endif
        }
        .modifier(RowMatch(row: .session(session.key)))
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
    /// What the list shows: how a row stands to the filter.
    @Entry fileprivate var sessionList = SessionListContent([], unfolded: [], shipped: .whole)
}

/// Nothing in the list matches the filter. Messages aren't looked in here: the search of every session is offered with
/// the same text.
private struct NoMatches: View {
    let text: String
    let clear: () -> Void
    let search: (String) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        let words = text.trimmingCharacters(in: .whitespaces)
        VStack(spacing: theme.space.m) {
            PitonEmptyState(
                "No sessions match", symbol: .funnel,
                hint: words.isEmpty ? nil : "Only names, workers, and flags are looked in here."
            )
            .fixedSize(horizontal: false, vertical: true)
            Button("Clear Filter", action: clear).buttonStyle(PitonButton(.filled, size: .s))
            if !words.isEmpty {
                Button("Search Messages for \u{201c}\(words)\u{201d}") { search(words) }
                    // As typed, not in a button's capitals.
                    .buttonStyle(PitonButton(.bare))
                    .font(theme.typography.content(.footnote))
                    .lineLimit(1)
            }
        }
        .focusable(false)
        .frame(maxWidth: .infinity)
    }
}

/// How a row stands to the filter: one that's only there for those under it is dimmed, and the open one that no longer
/// matches has a dashed outline until another opens.
private struct RowMatch: ViewModifier {
    let row: SessionListRow
    @Environment(\.sessionList) private var list
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content
            .opacity(list.isContext(row) ? 0.5 : 1)
            .overlay {
                if list.kept == row {
                    PitonShape(.l, in: theme)
                        .stroke(theme.dim, style: StrokeStyle(lineWidth: theme.borderWidth, dash: [4, 3]))
                        .allowsHitTesting(false)
                }
            }
    }
}

/// Outlines a row's card while the keys are on it: apart from the open one's look, which it may have too.
private struct RowOutline: ViewModifier {
    let row: SessionScreen?
    @Environment(\.outlinedRow) private var outlined

    func body(content: Content) -> some View {
        content.tileFocus(outlined.map { $0.isSame(as: row) } ?? false)
    }
}

/// Draws the end of the covered card above behind a row's own, as that card looks (`GroupLine.covers`).
private struct CoveredEnd: ViewModifier {
    let line: GroupLine
    let selection: SessionListRow?
    @Environment(\.outlinedRow) private var outlined

    func body(content: Content) -> some View {
        if let session = line.covers {
            content.coveredTileEnd(
                selected: selection == .session(session),
                focused: outlined.map { $0.isSame(as: .session(session)) } ?? false,
                underSelected: selection != nil && selection == line.row, gap: ListRowSpacing.gap)
        } else {
            content
        }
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
            case .row, .closingGroup:
                EdgeInsets(
                    top: ListRowSpacing.gap, leading: SessionListInsets.side, bottom: ListRowSpacing.gap,
                    trailing: SessionListInsets.side)
            case .inGroup:
                EdgeInsets(
                    top: ListRowSpacing.gap, leading: SessionListInsets.side, bottom: 0,
                    trailing: SessionListInsets.side)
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

/// The session list's room at its sides, its rows' and its field's.
enum SessionListInsets {
    static let side: CGFloat = 12
}

/// How a session list row is spaced from the next: an ordinary row, a row inside a group (closer to the next, which is
/// its group's too), or a group's last row (spaced as an ordinary row from what follows).
enum ListRowSpacing {
    case row, inGroup, closingGroup

    /// Over every row, and under the ones that aren't followed by one of their group: what a group's hairlines and a covered
    /// card's end reach up across.
    static let gap: CGFloat = 4

    init(_ line: GroupLine) {
        switch line.item {
        // A thread of a project without a chat: in no group.
        case .session where line.rails.isEmpty: self = .row
        case .session, .chat, .projectChat, .header, .covered, .pile:
            self = line.closesGroup ? .closingGroup : .inGroup
        }
    }
}

/// A project's name and session count, above its sessions, with its menu: new sessions there, and its history. While a filter
/// is on, how many of its rows it shows; what waits in the hidden ones is the filter's line to say.
struct ProjectHeader: View {
    @Environment(\.theme) private var theme
    let project: ProjectGroup
    var filtered: SessionListContent.Count?
    /// Opens the project's menu under the given frame.
    let menu: (CGRect) -> Void
    @State private var frame: CGRect = .zero
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(spacing: 8) {
            Rectangle().fill(theme.accent.fg).frame(width: theme.markerWidth, height: theme.space.m)
            SectionLabel(project.name, color: theme.text)
            if filtered == nil {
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
            }
            Rectangle().fill(theme.hairline).frame(height: 1)
            Text(filtered.map { "\($0.shown) of \($0.total)" } ?? "\(project.sessionCount)")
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

/// The row that shows or hides some of the list's sessions: a project's stopped ones, or an expanded pile's.
struct ListFold: View {
    @Environment(\.theme) private var theme
    let title: String
    /// How many of the hidden ones are unread.
    var unread = 0
    let unfolded: Bool
    let toggle: () -> Void
    @Environment(\.typography) private var typography

    var body: some View {
        Button(action: toggle) {
            HStack(spacing: 6) {
                Image(systemName: unfolded ? "chevron.down" : "chevron.right")
                Text(title)
                UnreadCount(count: unread)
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
        PitonStatusDot(color: theme.state(state), label: labels.word(state))
    }
}
