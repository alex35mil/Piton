import PitonKit
import SwiftUI

/// What the app's split view shows: the sessions (list and conversation) or the settings (sections and the chosen one).
public enum RootMode: Hashable, Sendable {
    case sessions
    case settings
}

/// The app: a sidebar and the content beside it. On the Mac and the iPhone it shows sessions only; their settings live
/// elsewhere (the Settings window, the phone's Settings tab). On the iPad (`address` set) a switcher at the bottom of
/// the sidebar flips it between sessions and settings; each keeps its selection while the other is shown.
public struct RootView: View {
    @Environment(\.theme) private var theme
    let store: Store
    let address: HostAddressSetting?
    @State private var mode = RootMode.sessions
    /// The window's actions, and the state they change: the selection, the new-session sheet, the palette.
    @State private var actions: ActionHandler
    /// The iPad's settings mode: the section shown, shared by the sidebar and the page.
    @State private var settingsSelection = SettingsSelection()
    /// The image viewer, for every image strip in the app.
    @State private var viewer: ImageViewerModel
    /// Each shown session's images, kept while the store keeps its model.
    @State private var images: ImageLibraries
    /// Each shown session's conversation rows (their heights and state), kept while the store keeps its model.
    @State private var conversationRows = ConversationRowCache()
    /// The window's width: the conversation column is centered on it (`SessionLayout`).
    @State private var windowWidth: CGFloat = 0

    /// `store` is owned by the app, which starts and stops it (on the Mac it's shared with the menu bar item). With
    /// `address`, the Mac's, the sidebar can switch to the settings, which edit it (the iPad). With `initialSession`, the
    /// window opens with that session selected (the conversation bench, `piton-bench`).
    public init(store: Store, address: HostAddressSetting? = nil, initialSession: SessionKey? = nil) {
        self.store = store
        self.address = address
        let actions = ActionHandler(store: store)
        if let initialSession { actions.select(initialSession) }
        _actions = State(initialValue: actions)
        let viewer = ImageViewerModel()
        viewer.theme = { [weak store] in store?.theme }
        _viewer = State(initialValue: viewer)
        _images = State(initialValue: ImageLibraries(store: store))
    }

    private var selection: SessionKey? { actions.selection }

    /// The column a compact split view (iPhone) shows: the detail whenever something is selected, so a selection with no
    /// list row (a new prompt from the picker, not saved yet) navigates too; going back clears the selection.
    private var compactColumn: Binding<NavigationSplitViewColumn> {
        Binding(
            get: { actions.selected == nil ? .sidebar : .detail },
            set: { column in
                if column == .sidebar { actions.selected = nil }
            })
    }

    /// The sidebar is hidden while the Inspector shows: it takes the whole window. Hiding it by hand, otherwise, stays the
    /// user's.
    private var columns: Binding<NavigationSplitViewVisibility> {
        Binding(
            get: { actions.inspector == nil ? sidebarColumns : .detailOnly },
            set: { visibility in if actions.inspector == nil { sidebarColumns = visibility } })
    }

    @State private var sidebarColumns = NavigationSplitViewVisibility.automatic

    /// The Inspector pushed on the detail column's stack: the system's back (iPhone's button and edge swipe, the Mac's
    /// and iPad's) closes it.
    private var inspectorPath: Binding<[SessionInspector]> {
        Binding(
            get: { actions.inspector.map { [$0] } ?? [] },
            set: { path in if path.isEmpty { actions.inspector = nil } })
    }

    public var body: some View {
        NavigationSplitView(columnVisibility: columns, preferredCompactColumn: compactColumn) {
            Group {
                #if os(macOS)
                    // The window has no title bar: the sidebar's own top row, above the list, has the traffic lights'
                    // room, New Session, and the sidebar's toggle. No system toggle: the toolbar that drew it is gone.
                    VStack(spacing: 0) {
                        sidebarHeader
                        sidebar
                    }
                    // One surface, the row included (the list's canvas is its own).
                    .background(GridBackground())
                    .ignoresSafeArea(.container, edges: .top)
                    .toolbar(removing: .sidebarToggle)
                #else
                    sidebar
                #endif
            }
            // Room for a title and the workspace/status line; the user can still drag it.
            .navigationSplitViewColumnWidth(min: 260, ideal: 320, max: 480)
            .canvasBars()
            #if os(iOS)
                .toolbar {
                    if address != nil {
                        ToolbarItem(placement: .bottomBar) {
                            Picker("Show", selection: $mode) {
                                Label("Sessions", systemImage: "bubble.left.and.text.bubble.right")
                                .tag(RootMode.sessions)
                                Label("Settings", systemImage: "gearshape").tag(RootMode.settings)
                            }
                            .pickerStyle(.segmented)
                            .fixedSize()
                        }
                    }
                }
            #endif
        } detail: {
            NavigationStack(path: inspectorPath) {
                detail
                    #if os(macOS)
                        // The window has no title bar: the detail's top row is the shown screen's heading
                        // (`DetailHeading`, in `SessionLayout`); while the sidebar is hidden, it leaves the traffic
                        // lights room and has the sidebar's toggle.
                        .environment(\.sidebarShown, columns.wrappedValue != .detailOnly)
                        .environment(\.sidebarToggle, AnyView(sidebarToggle))
                        .ignoresSafeArea(.container, edges: .top)
                    #endif
                    .navigationDestination(for: SessionInspector.self) { inspector in
                        InspectorView(inspector: inspector)
                            .canvasBars()
                            .toolbar(.hidden, for: .automatic)
                            #if os(macOS)
                                // Its bar is the window's top row, level with the traffic lights, as the detail's is.
                                .ignoresSafeArea(.container, edges: .top)
                            #else
                                .toolbar(.hidden, for: .tabBar)
                            #endif
                    }
            }
        }
        #if os(macOS)
            // The traffic lights on the top rows, whichever columns show (the sidebar hidden too).
            .background(TrafficLights())
        #endif
        .environment(\.openInspector, OpenInspector(actions))
        .readingType()
        .environment(\.windowWidth, windowWidth)
        .onGeometryChange(for: CGFloat.self) {
            $0.size.width
        } action: {
            windowWidth = $0
        }
        // Every modal joins the window's modal stack, so Esc and ⌘W close the topmost one. Inside `.environment` below:
        // they read the handler from it.
        // The new-session flow, a picker over the window like the palette: it joins the modal stack itself.
        .overlay {
            if let start = actions.picking {
                NewSessionPicker(store: store, start: start) { outcome in
                    actions.picking = nil
                    switch outcome {
                    case .prompt(let chosen): actions.selected = .newSession(NewPrompt(chosen))
                    case .projectChat(let project): Task { await actions.openChat(.project(source: project)) }
                    }
                } showSession: { key in
                    actions.picking = nil
                    actions.select(key)
                } close: {
                    actions.picking = nil
                }
                .id(start.id)
            }
        }
        // The memory editor on the iPhone: a sheet (elsewhere a panel over the window, after the floating chat's).
        .sheet(
            item: Binding(
                get: { PanelPresentation.current == .sheet ? actions.editingMemory : nil },
                set: { if $0 == nil { actions.editingMemory = nil } })
        ) { chat in
            MemoryEditorView(store: store, chat: chat, presentation: .sheet) { actions.editingMemory = nil }
                .modalKeys()
        }
        .modalDismissal(isPresented: actions.editingMemory != nil) { actions.editingMemory = nil }
        // The floating chat on the iPhone: a half-height sheet (elsewhere it floats over the main area).
        .sheet(
            isPresented: Binding(
                get: { actions.floating != nil && PanelPresentation.current == .sheet },
                set: { if !$0 { actions.floating = nil } })
        ) {
            if let chat = actions.floating {
                FloatingChat(store: store, chat: chat, presentation: .sheet)
                    .presentationDetents([.medium, .large])
                    .modalKeys()
            }
        }
        // The explorer: a panel over the window (the Inspector too), a sheet on the iPhone. A file opened from it closes
        // it.
        .sheet(
            isPresented: Binding(
                get: { actions.explorerShown != nil && PanelPresentation.current == .sheet },
                // Dismissed by the user; hidden by an opened file, it's off screen already.
                set: { if !$0, actions.explorerShown != nil { actions.closeExplorer() } })
        ) {
            if let explorer = actions.explorer?.model {
                ExplorerPanel(model: explorer, presentation: .sheet) { actions.closeExplorer() }
                    .modalKeys()
            }
        }
        .overlay {
            if let explorer = actions.explorerShown, PanelPresentation.current == .floating {
                ExplorerPanel(model: explorer, presentation: .floating) { actions.closeExplorer() }
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: actions.explorerShown?.modal)
        // The floating chat (Mac, iPad), over the whole window: its backdrop dims the sidebar too.
        .overlay {
            if let chat = actions.floating, PanelPresentation.current == .floating {
                FloatingChat(store: store, chat: chat, presentation: .floating)
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: actions.floating)
        // The memory editor (Mac, iPad): the same kind of panel, over the floating chat when both are open.
        .overlay {
            if let chat = actions.editingMemory, PanelPresentation.current == .floating {
                PitonPanel(surface: .overlay, size: MemoryEditorView.size(in:), close: { actions.editingMemory = nil })
                {
                    _ in
                    MemoryEditorView(store: store, chat: chat, presentation: .floating) { actions.editingMemory = nil }
                }
                .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: actions.editingMemory?.chat)
        .overlay {
            // It joins the modal stack itself (`PitonPicker`), under the id its key handling checks.
            if let path = actions.palette {
                CommandPalette(handler: actions, path: path)
            }
        }
        .overlay {
            // The session picker (⌘T), a picker like the palette: it joins the modal stack itself.
            if actions.switchingSession {
                SessionPicker(handler: actions)
            }
        }
        .overlay {
            // The search picker (⇧⌘F).
            if actions.searchingSessions {
                SearchPicker(handler: actions)
            }
        }
        .overlay {
            // The session action picker (⌘K), over the floating chat when it acts on it.
            if let target = actions.choosingSessionAction {
                SessionActionPicker(handler: actions, target: target)
            }
        }
        .overlay {
            // The floating chat's chat picker (⌘T inside it), over the floating chat.
            if actions.switchingFloatingChat, actions.floating != nil {
                FloatingChatPicker(handler: actions)
            }
        }
        // A select's menu (the prompt box's model, thinking, where it runs), over everything.
        .windowMenu(actions.menu) { actions.menu = nil }
        // A tooltip, over everything but never in the way of a click.
        .windowTooltip(actions.tooltip)
        // A question over everything (the trust question, a new worker's protected files): over the sidebar and any
        // picker too.
        .modalDialog(actions.dialog)
        #if os(iOS)
            // Over the whole app, without a sheet: the conversation shows through as a swipe down fades the backdrop.
            .overlay {
                if let gallery = viewer.gallery {
                    ImageViewer(gallery: gallery) { viewer.close() }
                    .transition(.opacity)
                }
            }
            .animation(.easeInOut(duration: 0.2), value: viewer.gallery == nil)
            .modalDismissal(isPresented: viewer.gallery != nil) { viewer.close() }
        #endif
        .environment(viewer)
        .environment(\.imageLibraries, images)
        .environment(\.conversationRows, conversationRows)
        .onChange(of: store.shown) { _, shown in
            images.prune(keeping: shown)
            conversationRows.prune(keeping: shown)
        }
        .environment(actions)
        .focusedSceneValue(\.actionHandler, actions)
        // Every key goes through the keymap first.
        .keyDispatch(actions)
        // The selection is the source of truth for which session is watched: it changes only when the user navigates
        // (on iPhone, going back clears it). View appear/disappear events aren't reliable for this on iPhone. It stays
        // watched while the iPad shows the settings, so switching back finds it current. A live session's view is watched,
        // or a stopped one's file: a draft is watched once it goes live, and one that stops or resumes is watched anew.
        .onChange(of: actions.watched, initial: true) { old, new in watch(new, after: old) }
        // The floating chat's session: watched beside the selection (the store counts screens, so the same session on
        // both is one watch).
        .onChange(of: actions.floatingWatched, initial: true) { old, new in watch(new, after: old) }
        .onChange(of: onScreen, initial: true) { _, session in store.presence.shows = session }
        // A closed window, or a tab in front of this one, shows none.
        .onAppear { store.presence.shows = onScreen }
        .onDisappear { store.presence.shows = nil }
        .onChange(of: store.requested, initial: true) { _, requested in
            guard let requested else { return }
            store.requested = nil
            show(requested)
        }
    }

    /// The session on screen, in any state: the floating chat's over the selection. The host sends no notification for it
    /// while the app is in use (`Presence`).
    private var onScreen: SessionKey? {
        switch mode {
        case .sessions:
            if let floating = actions.floating.flatMap({ store.chat($0)?.session?.key }) { return floating }
            // Nothing happens in a conversation that's only read.
            if case .past = actions.selected { return nil }
            return selection
        case .settings: return nil
        }
    }

    /// Shows the session a tapped notification is about.
    private func show(_ requested: NotificationReply.ShownSession) {
        mode = .sessions
        actions.floating = nil
        switch requested {
        case .session(let key): actions.select(key)
        case .chat(let chat, _): actions.select(chat: chat)
        }
    }

    /// A screen shows `new` in place of `old`.
    private func watch(_ new: WatchedConversation?, after old: WatchedConversation?) {
        guard old != new else { return }
        if let old { store.unwatch(old.session) }
        if let new { store.watch(new.session, as: new.kind) }
    }

    #if os(macOS)
        /// The sidebar's top row: the traffic lights' room, then the sidebar's toggle and New Session at its trailing end.
        private var sidebarHeader: some View {
            WindowHeader(trafficLights: true) {
                Spacer(minLength: 0)
                Button("New Session", systemImage: "plus") { actions.perform(.startSession, on: Self.listPath) }
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .disabled(!actions.canRun(.startSession, on: Self.listPath))
                    .help("New Session")
                sidebarToggle
                    .padding(.trailing, theme.space.s)
            }
        }

        /// Shows or hides the sidebar, as the system's toggle did.
        private var sidebarToggle: some View {
            Button("Toggle Sidebar", systemImage: "sidebar.left") {
                withAnimation(.easeOut(duration: 0.2)) {
                    sidebarColumns = sidebarColumns == .detailOnly ? .all : .detailOnly
                }
            }
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .help("Toggle Sidebar")
        }

        /// The session list's context, where New Session runs from its row.
        private static let listPath = KeymapContext.sessionList.path
    #endif

    private var selectedBinding: Binding<Selected?> {
        Binding(get: { actions.selected }, set: { actions.selected = $0 })
    }

    @ViewBuilder private var sidebar: some View {
        switch (mode, address) {
        case (.sessions, _), (.settings, nil):
            SessionListView(store: store, selected: selectedBinding)
        case (.settings, .some):
            #if os(iOS)
                SettingsSidebar(sections: settingsSections(store), selection: $settingsSelection)
            #else
                SessionListView(store: store, selected: selectedBinding)
            #endif
        }
    }

    @ViewBuilder private var detail: some View {
        switch (mode, address) {
        case (.sessions, _), (.settings, nil):
            sessionDetail
        case (.settings, .some(let address)):
            #if os(iOS)
                NavigationStack {
                    SettingsPage(
                        section: settingsSelection.section, store: store,
                        connection: .device(address))
                }
                .id(settingsSelection)
                // Around the stack, so the pages a section pushes have them too. The split view's detail has a
                // navigation bar: a page's title goes there, as in iPad Settings.
                .environment(\.pageTitlePlace, .navigationBar)
                .settingsProblems(store)
            #else
                sessionDetail
            #endif
        }
    }

    /// The selected session in the conversation column, with its widgets (`SessionLayout`).
    private var sessionDetail: some View {
        SessionLayout(store: store, session: shownSession) { selectedDetail }
    }

    /// The session whose context the widgets show: the selected one while its conversation shows (it's live). A session
    /// being created, failed, or stopped shows a centered screen instead, with no widgets, as a new session does.
    private var shownSession: SessionKey? {
        actions.watched.flatMap { watched in
            switch watched.kind {
            case .live: watched.session
            case .stopped: nil
            }
        }
    }

    @ViewBuilder private var selectedDetail: some View {
        if case .newSession(let prompt) = actions.selected {
            NewSessionView(store: store, prompt: prompt) {
                if case .newSession(let shown) = actions.selected, shown.id == prompt.id {
                    actions.selected = .newSession(shown.sent)
                }
            } created: { shown in
                switch shown {
                case .session(let key): actions.select(key)
                case .chat(let chat): actions.select(chat: chat)
                case .newSession, .past: break
                }
            }
            .id(prompt.id)
            .canvasBars()
            #if os(iOS)
                .toolbar(.hidden, for: .tabBar)
            #endif
        } else if let chat = actions.selectedChat {
            ChatView(store: store, chat: chat)
                .canvasBars()
                #if os(iOS)
                    .toolbar(.hidden, for: .tabBar)
                #endif
        } else if case .past(let past) = actions.selected {
            PastConversationView(store: store, past: past)
                .id(past)
                .canvasBars()
                #if os(iOS)
                    .toolbar(.hidden, for: .tabBar)
                #endif
        } else if let selection, store.entry(selection) != nil {
            SessionView(store: store, session: selection)
                .id(selection)
                .canvasBars()
                #if os(iOS)
                    // The phone's tab bar belongs to the top level (Sessions | Settings), not to a conversation.
                    .toolbar(.hidden, for: .tabBar)
                #endif
        } else {
            PitonEmptyState("Select a session", symbol: .robot)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(GridBackground())
                .canvasBars()
        }
    }
}
