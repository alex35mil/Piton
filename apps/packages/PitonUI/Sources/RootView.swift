import PitonKit
import SwiftUI

/// What the app's split view shows: the sessions (list and conversation) or the settings (sections and the chosen one).
public enum RootMode: Hashable, Sendable {
    case sessions
    case settings
}

/// The sidebar's limits: the user drags it between them.
enum SidebarWidth {
    static let least: CGFloat = 260
    static let ideal: CGFloat = 320
    static let most: CGFloat = 480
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
    #if os(iOS)
        @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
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

    /// The sidebar is hidden while the Inspector shows, which takes all of the window. Hiding it by hand, otherwise, stays the
    /// user's. The Review Panel over the window is drawn over the sidebar, which stays as it is under it.
    private var columns: Binding<NavigationSplitViewVisibility> {
        Binding(
            get: { actions.inspector != nil ? .detailOnly : sidebarColumns },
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
            .navigationSplitViewColumnWidth(
                min: SidebarWidth.least, ideal: SidebarWidth.ideal, max: SidebarWidth.most
            )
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
        .accessibilityHidden(reviewPanelShown != nil && actions.reviewPanelCovers)
        .overlay(alignment: .topTrailing) { reviewPanel }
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
        // The session list's filters. With one column the list has them itself.
        .overlay {
            if actions.sessionFilter.presentation == .floating, actions.sessionFilter.page != nil {
                SessionFilterPanel(model: actions.sessionFilter)
            }
        }
        .onChange(of: actions.sidebarRequests) { showSidebar() }
        .onChange(of: columnsFit, initial: true) { _, fit in
            actions.sessionFilter.presentation = fit ? .floating : .sheet
            actions.listPlace = fit ? .beside : .alone
        }
        // The floating panel on the iPhone: a half-height sheet (elsewhere it floats over the main area).
        .sheet(
            isPresented: Binding(
                get: { floatingSheet != nil },
                set: { if !$0 { actions.closeFloating() } })
        ) {
            if let screen = floatingSheet {
                FloatingPanel(store: store, screen: screen, presentation: .sheet)
                    .windowOverlays(store: store, isFront: true)
                    .presentationDetents([.medium, .large], selection: floatingDetent)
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
        // The floating panel (Mac, iPad), over the whole window: its backdrop dims the sidebar too.
        .overlay {
            if let screen = actions.floating, PanelPresentation.current == .floating {
                FloatingPanel(store: store, screen: screen, presentation: .floating)
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: actions.floating)
        // The search of every session (⇧⌘F), over all of it: the panel too.
        .overlay {
            if actions.searchingSessions {
                SearchBrowser(model: actions.searchBrowser, store: store, close: actions.closeSearch)
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: actions.searchingSessions)
        .windowOverlays(store: store, isFront: floatingSheet == nil)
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
        // The floating panel's session and the search view's are watched beside the selection (the store counts screens, so
        // the same session on two is one watch). The first call has the same as both: a window opened on a session that's
        // loaded already, with nothing to let go.
        .onChange(of: actions.watchedConversations, initial: true) { old, new in
            actions.watch(new, after: old == new ? [] : old)
        }
        .onChange(of: actions.floatingListing) { old, new in actions.floatingListingChanged(from: old, to: new) }
        .onChange(of: onScreen, initial: true) { _, session in store.presence.shows = session }
        // A new mockup opens beside the conversation the user is looking at.
        .onChange(of: actions.newestMockup) { old, new in actions.newestMockupChanged(from: old, to: new) }
        // A closed window, or a tab in front of this one, shows none.
        .onAppear { store.presence.shows = onScreen }
        .onDisappear { store.presence.shows = nil }
        .onChange(of: store.requested, initial: true) { _, requested in
            guard let requested else { return }
            store.requested = nil
            show(requested)
        }
    }

    /// The Review Panel while the sessions show: an iPad's settings never have it over them.
    private var reviewPanelShown: PreviewPanelModel? {
        switch mode {
        case .sessions: actions.reviewPanel
        case .settings: nil
        }
    }

    /// The Review Panel, beside the conversation (`SessionLayout` leaves it the room) or over all of the window. It's one view in
    /// one place either way, so its page stays as it is when it takes the whole window, and neither changes the sidebar.
    @ViewBuilder private var reviewPanel: some View {
        let covers = actions.reviewPanelCovers
        if let model = reviewPanelShown {
            PreviewPanelView(model: model, covers: covers)
                .frame(maxWidth: covers ? .infinity : actions.reviewPanelBeside.map { CGFloat($0.panel) })
                .padding(.top, covers ? 0 : actions.reviewPanelTop)
                .ignoresSafeArea(.container, edges: panelIgnores(covers: covers))
                // The agent showed something more, it was opened on another device, or the user is back at it.
                .onChange(of: actions.previewsLookedAt, initial: true) { _, previews in
                    if previews != nil { model.refresh() }
                }
                .id(model.panel.session)
                // It slides as one: without this, what loads on the way is at its final place at once, ahead of the panel.
                .geometryGroup()
                .transition(.move(edge: .trailing))
        }
    }

    /// The Mac's window has no title bar, and beside the conversation the panel starts where the detail does.
    private func panelIgnores(covers: Bool) -> Edge.Set {
        #if os(macOS)
            .top
        #else
            covers ? [] : .top
        #endif
    }

    /// The iPhone's sheet as the user has it, all of its height while a prompt is expanded in it.
    @State private var sheetDetent = PresentationDetent.medium
    private var floatingDetent: Binding<PresentationDetent> {
        Binding(
            get: { actions.expandedPrompt == nil ? sheetDetent : .large },
            set: { if actions.expandedPrompt == nil { sheetDetent = $0 } })
    }

    /// What the iPhone's sheet shows, while the floating panel is one.
    private var floatingSheet: SessionScreen? {
        switch PanelPresentation.current {
        case .floating: nil
        case .sheet: actions.floating
        }
    }

    /// The session on screen, in any state: the floating panel's over the selection. The host sends no notification for it
    /// while the app is in use (`Presence`).
    private var onScreen: SessionKey? {
        switch mode {
        case .sessions:
            // The search view and an expanded prompt cover them all, and nothing happens in a conversation that's only read.
            if actions.searchingSessions || actions.expandedPrompt != nil { return nil }
            if case .past = actions.floating ?? actions.selected { return nil }
            return actions.session(of: actions.floating) ?? selection
        case .settings: return nil
        }
    }

    /// Whether the window has room for the sidebar beside a session: an iPhone's hasn't, nor a narrow window of an iPad.
    private var columnsFit: Bool {
        #if os(macOS)
            true
        #else
            sizeClass != .compact
        #endif
    }

    /// Brings the session list on screen, for a key that goes to it: with one column, from the session over it.
    private func showSidebar() {
        mode = .sessions
        if !columnsFit {
            actions.selected = nil
        } else if sidebarColumns == .detailOnly {
            sidebarColumns = .all
        }
    }

    /// Shows the session a tapped notification is about.
    private func show(_ requested: NotificationReply.ShownSession) {
        mode = .sessions
        actions.closeExpandedPrompt()
        actions.closeFloating()
        switch requested {
        case .session(let key): actions.select(key)
        case .chat(let chat, _): actions.select(chat: chat)
        }
    }

    #if os(macOS)
        /// The sidebar's top row: the traffic lights' room, then the Assistant, New Session, and the sidebar's toggle at its
        /// trailing end.
        private var sidebarHeader: some View {
            WindowHeader(trafficLights: true, roomBelow: true) {
                Spacer(minLength: 0)
                AssistantButton(store: store)
                Button("New Session", systemImage: "plus") { actions.perform(.startSession, on: Self.listPath) }
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .disabled(!actions.canRun(.startSession, on: Self.listPath))
                    .help("New Session")
                sidebarToggle
                    // Its symbol is wider than the others: this makes the gaps between the symbols equal.
                    .padding(.leading, 1.5)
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

    private var selectedBinding: Binding<SessionScreen?> {
        Binding(get: { actions.selected }, set: { actions.selected = $0 })
    }

    @ViewBuilder private var sidebar: some View {
        switch (mode, address) {
        case (.sessions, _), (.settings, nil):
            sessionList
        case (.settings, .some):
            #if os(iOS)
                SettingsSidebar(sections: settingsSections(store), selection: $settingsSelection)
            #else
                sessionList
            #endif
        }
    }

    private var sessionList: some View {
        SessionListView(store: store, selected: selectedBinding)
            .focusArea(.sidebar, isEnabled: columns.wrappedValue != .detailOnly, outlined: false)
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
        // Its widgets are there while its conversation shows and it's live. A session being created, failed, or stopped has none,
        // as a new session.
        SessionLayout(store: store, session: actions.widgetsSession) { selectedDetail }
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
            .barTitle("New Session", phone: .large)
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
