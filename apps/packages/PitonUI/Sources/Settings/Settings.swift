import PitonKit
import SwiftUI

/// Settings: the daemon lists its sections in order (`DaemonState.settingsSections`, or the bundled copy before any host),
/// each under its group, and places every setting in one (`Setting.place`). The containers differ: a sidebar of sections
/// in the Mac's Settings window (`SettingsSplit`) and in the iPad's app window (RootView's settings mode), a list that
/// pushes sections in the phone's Settings tab. Each section is one page (`SettingsPage`), shared by every platform.
extension SettingsSection {
    /// Its symbol in the section list.
    var systemImage: String {
        switch self {
        case .general: "gearshape"
        case .connection: "network"
        case .theme: "paintpalette"
        case .workspace: "rectangle.split.3x1"
        case .keyboard: "keyboard"
        case .sessions: "bubble.left.and.text.bubble.right"
        case .chats: "ellipsis.bubble"
        case .sandbox: "shield.lefthalf.filled"
        case .workers: "square.on.square.dashed"
        case .integrations: "puzzlepiece.extension"
        case .pi: "terminal"
        case .logging: "waveform.path.ecg"
        }
    }

    /// One line under the page's title.
    var lead: String {
        switch self {
        case .general: "This host's state."
        case .connection: "How this device reaches Piton, and how others reach the host."
        case .theme: "How the apps look. Any setting can differ per device."
        case .workspace: "What the session list and a session show."
        case .keyboard: "Shortcuts for the app's actions."
        case .sessions: "Where sessions start, what they start with, and when they wait for you."
        case .chats: "Standing conversations: the app's, each project's, and each Epic's."
        case .sandbox: "What sandboxed sessions may do. Projects can override any of it."
        case .workers: "Copies of a project an agent works in."
        case .integrations: "Tools the host runs every session through."
        case .pi: "How the host starts and stops Pi."
        case .logging: "What Piton records for troubleshooting."
        }
    }
}

/// The sections this device lists: the host's, else the bundled list.
@MainActor func settingsSections(_ store: Store?) -> [SettingsSectionInfo] {
    store?.daemon?.settingsSections ?? SettingsSectionInfo.bundled(for: ClientDevice.current)
}

/// A section's title, as the list names it.
@MainActor func settingsTitle(_ section: SettingsSection, _ store: Store?) -> String {
    settingsSections(store).first { $0.section == section }?.title ?? section.rawValue.capitalized
}

/// Where a subsection's settings live in the files, as the daemon says: shown faintly beside its title.
@MainActor func settingsCaption(_ section: SettingsSection, _ subsection: String, _ store: Store?) -> String? {
    settingsSections(store).first { $0.section == section }?.caption(subsection)
}

extension PitonSection {
    /// The subsection `setting` is placed in: its title, caption, and page anchor from the daemon.
    @MainActor init(
        placing setting: Setting, store: Store, @ViewBuilder rows: @escaping () -> Rows,
        @ViewBuilder advanced: @escaping () -> Advanced
    ) {
        let place = setting.place
        self.init(
            place.subsection, caption: settingsCaption(place.section, place.subsection, store),
            anchor: place.subsection,
            rows: rows, advanced: advanced)
    }
}

extension PitonSection where Advanced == EmptyView {
    @MainActor init(placing setting: Setting, store: Store, @ViewBuilder rows: @escaping () -> Rows) {
        self.init(placing: setting, store: store, rows: rows, advanced: { EmptyView() })
    }
}

/// Settings' own window (the Mac's) or tab (the phone's) draws its selects' menus, its tooltips, and its dialogs over
/// itself, as the app's window does: the action handler RootView gives the app's window, made here for Settings alone.
/// The iPad's settings mode is inside RootView and uses its window's.
private struct SettingsOverlays: ViewModifier {
    @State private var actions: ActionHandler

    init(store: Store) {
        _actions = State(initialValue: ActionHandler(store: store))
    }

    func body(content: Content) -> some View {
        content
            .windowMenu(actions.menu) { actions.menu = nil }
            .windowTooltip(actions.tooltip)
            .modalDialog(actions.dialog)
            // Below the overlays, so what they draw (a menu's tooltips) has the handler too.
            .environment(actions)
    }
}

extension View {
    /// Settings' menus, tooltips, and dialogs open over this view (`SettingsOverlays`).
    fileprivate func settingsOverlays(_ store: Store) -> some View {
        modifier(SettingsOverlays(store: store))
    }
}

/// Where the Settings window and the iPad keep their place: the section shown and the subsection scrolled to.
struct SettingsSelection: Equatable {
    var section: SettingsSection = .general
    var subsection: String?
}

/// The section list in a sidebar: each group's label and its sections as rows, the selected one with its subsections
/// under it. A click or tap selects; ↑ and ↓ move between sections on a keyboard. The Mac's Settings window has its own
/// split view (`SettingsSplit`); the iPad shows it in the app's split view, in place of the sessions.
struct SettingsSidebar: View {
    let sections: [SettingsSectionInfo]
    let anchors: (SettingsSection) -> [PageAnchor]
    @Binding var selection: SettingsSelection
    @FocusState private var focused: Bool
    @Environment(\.theme) private var theme

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(groups, id: \.title) { group in
                    SectionLabel(group.title)
                        // At the rows' symbols.
                        .padding(.horizontal, theme.length("row.inset") + theme.length("row.padding.horizontal"))
                        .padding(.top, theme.space.m)
                        .padding(.bottom, theme.space.xs)
                    ForEach(group.sections) { info in
                        let selected = info.section == selection.section
                        Button {
                            selection = SettingsSelection(section: info.section)
                        } label: {
                            PitonRow(info.title, systemImage: info.section.systemImage, selected: selected)
                                .text(.settings)
                        }
                        .buttonStyle(.plain)
                        if selected {
                            ForEach(anchors(info.section)) { anchor in
                                subsection(anchor)
                            }
                        }
                    }
                }
            }
            .padding(.bottom, theme.space.m)
        }
        // No scroller's strip beside the rows (a mouse shows one always): the list still scrolls.
        .scrollIndicators(.never)
        .background(theme.surface(.base).ignoresSafeArea())
        .focusable()
        .focused($focused)
        .focusEffectDisabled()
        .onKeyPress(.downArrow) { move(1) }
        .onKeyPress(.upArrow) { move(-1) }
        .onAppear { focused = true }
    }

    private func subsection(_ anchor: PageAnchor) -> some View {
        let current = selection.subsection == anchor.id
        return Button {
            selection.subsection = anchor.id
        } label: {
            Text(anchor.title)
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(current ? theme.accent.fg : theme.secondary)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
                // Under its section's name, not its symbol.
                .padding(.leading, theme.rowTitleLeading(.settings))
                .padding(.trailing, theme.space.m)
                .padding(.vertical, 3)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private struct Group {
        let title: String
        var sections: [SettingsSectionInfo]
    }

    /// The sections under their groups, in the daemon's order.
    private var groups: [Group] {
        sections.reduce(into: []) { groups, info in
            if groups.last?.title == info.groupTitle {
                groups[groups.count - 1].sections.append(info)
            } else {
                groups.append(Group(title: info.groupTitle, sections: [info]))
            }
        }
    }

    private func move(_ step: Int) -> KeyPress.Result {
        let order = sections.map(\.section)
        guard let index = order.firstIndex(of: selection.section) else { return .ignored }
        let next = index + step
        guard order.indices.contains(next) else { return .handled }
        selection = SettingsSelection(section: order[next])
        return .handled
    }
}

/// Settings as a sidebar of sections with the chosen one beside it, as in System Settings: the Mac's Settings window. The
/// sidebar is laid out at `sidebarWidth` beside the page, not in a split view: the window has nothing a split view adds
/// (collapsing, resizing columns), and the split view took the column's width only as a preference, narrowing it until
/// names were cut off. `content` is a section's page, given the subsection to scroll to; it keeps a navigation stack for
/// the pages a section pushes (the theme's font picker).
struct SettingsSplit<Content: View>: View {
    let sections: [SettingsSectionInfo]
    let sidebarWidth: CGFloat
    let anchors: (SettingsSection) -> [PageAnchor]
    @ViewBuilder let content: (SettingsSection, Binding<String?>) -> Content
    @State private var selection = SettingsSelection()
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                #if os(macOS)
                    // The window has no title bar: the sidebar's top row is the traffic lights' room, and drags the
                    // window.
                    WindowHeader(trafficLights: true) { Spacer(minLength: 0) }
                #endif
                SettingsSidebar(sections: sections, anchors: anchors, selection: $selection)
            }
            .frame(width: sidebarWidth)
            .background(theme.surface(.base))
            PitonDivider(axis: .vertical)
            NavigationStack {
                content(selection.section, $selection.subsection)
                    .id(selection.section)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.surface(.base).ignoresSafeArea())
        #if os(macOS)
            .ignoresSafeArea(.container, edges: .top)
            // No title and no toolbar band: the page draws its own title on the traffic lights' row.
            .toolbar(removing: .title)
            .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
            .background(TrafficLights())
        #endif
    }
}

/// One section's page on any device: the views each section has, and, for a section whose own design hasn't come yet,
/// its settings as generic rows grouped by the daemon's subsections.
struct SettingsPage: View {
    let section: SettingsSection
    let store: Store
    let connection: ConnectionPlace
    @Binding var subsection: String?
    var chips = false

    var body: some View {
        // A section of the host's settings waits for the host's state: until the daemon has reported it (connecting, or
        // the host lost), it says so instead of showing an empty page. General, Connection, Keyboard, and Logging have
        // rows of their own without it; Theme says so itself.
        switch (section, store.daemon) {
        case (.general, _):
            GeneralSettings(store: store, subsection: $subsection, chips: chips)
        case (.connection, _):
            ConnectionSettings(store: store, place: connection, subsection: $subsection, chips: chips)
        case (.theme, _):
            ThemeSettings(store: store, subsection: $subsection, chips: chips)
        case (.keyboard, _):
            KeyboardSettings(store: store, subsection: $subsection)
        case (.logging, _):
            LoggingPage(store: store, subsection: $subsection, chips: chips)
        case (.workspace, .some):
            GenericSettings(store: store, section: section, subsection: $subsection, chips: chips) {
                LayoutChoice(store: store)
                WidgetChoice(store: store)
            }
        case (.sessions, .some), (.chats, .some), (.sandbox, .some), (.workers, .some), (.integrations, .some),
            (.pi, .some):
            GenericSettings(store: store, section: section, subsection: $subsection, chips: chips) { EmptyView() }
        case (.workspace, nil), (.sessions, nil), (.chats, nil), (.sandbox, nil), (.workers, nil), (.integrations, nil),
            (.pi, nil):
            NotConnectedPage(section: section, store: store)
        }
    }

    /// The subsections this device shows for `section`: its own rows' (General's About, Connection's Status), then the
    /// daemon's, in order.
    static func anchors(_ section: SettingsSection, store: Store?, connection: ConnectionPlace) -> [PageAnchor] {
        let own: [PageAnchor] =
            switch section {
            case .general: []
            case .connection: ConnectionSettings.ownAnchors(connection)
            case .logging: LoggingPage.ownAnchors
            case .workspace, .keyboard, .sessions, .chats, .sandbox, .workers, .integrations, .pi: []
            case .theme: ThemeSettings.anchors(store?.daemon)
            }
        let placed = SettingsPlaces(store?.daemon?.settings ?? [], section: section).subsections.map {
            PageAnchor(id: $0.title, title: $0.title)
        }
        let after: [PageAnchor] =
            switch section {
            case .general: [PageAnchor(id: GeneralSettings.about, title: GeneralSettings.about)]
            case .connection, .theme, .workspace, .keyboard, .sessions, .chats, .sandbox, .workers, .integrations, .pi,
                .logging:
                []
            }
        // Sections without their own design yet show the daemon's subsections only once their view draws them.
        // Keyboard's subsections are its contexts.
        switch section {
        case .general, .connection, .workspace, .sessions, .chats, .sandbox, .workers, .integrations, .pi, .logging:
            return own + placed + after
        case .keyboard:
            return KeyboardSettings.anchors(store?.device ?? .mac)
        case .theme:
            return own
        }
    }
}

/// A section's settings by subsection, in the daemon's order.
struct SettingsPlaces {
    struct Subsection: Identifiable {
        let title: String
        var basic: [Setting]
        var advanced: [Setting]
        var id: String { title }
    }

    let subsections: [Subsection]

    /// `settings` placed in `section`, leaving out the keys in `drawn` (the ones the section's own view draws).
    init(_ settings: [Setting], section: SettingsSection, drawn: Set<String> = []) {
        subsections = settings.reduce(into: []) { subsections, setting in
            guard setting.place.section == section, !drawn.contains(setting.key) else { return }
            let index =
                subsections.firstIndex { $0.title == setting.place.subsection }
                ?? {
                    subsections.append(Subsection(title: setting.place.subsection, basic: [], advanced: []))
                    return subsections.count - 1
                }()
            if setting.place.advanced {
                subsections[index].advanced.append(setting)
            } else {
                subsections[index].basic.append(setting)
            }
        }
    }

    func subsection(_ title: String) -> Subsection? {
        subsections.first { $0.title == title }
    }
}

/// A section of the host's settings while the host hasn't reported them: connecting, or the host lost. Connection says
/// why.
struct NotConnectedPage: View {
    let section: SettingsSection
    let store: Store

    var body: some View {
        PitonPage(settingsTitle(section, store), lead: section.lead) {
            PitonEmptyState(
                "Not connected to the host", systemImage: "network.slash",
                hint: "These settings are the host's. Connection shows where it stands."
            )
            .frame(maxWidth: .infinity)
            .padding(.top, 40)
        }
    }
}

/// The host's state: keep-awake, and the daemon's version and live sessions.
public struct GeneralSettings: View {
    let store: Store
    @Binding var subsection: String?
    var chips = false

    static let about = "About"

    public init(store: Store) {
        self.store = store
        _subsection = .constant(nil)
    }

    init(store: Store, subsection: Binding<String?>, chips: Bool) {
        self.store = store
        _subsection = subsection
        self.chips = chips
    }

    public var body: some View {
        let places = SettingsPlaces(store.daemon?.settings ?? [], section: .general, drawn: ["keep_awake"])
        PitonPage(
            "General", lead: SettingsSection.general.lead,
            anchors: SettingsPage.anchors(.general, store: store, connection: .none), selection: $subsection,
            chips: chips
        ) {
            if let keepAwake = store.daemon?.setting(.host, "keep_awake") {
                PitonSection(placing: keepAwake, store: store) {
                    KeepAwakeToggle(store: store, setting: keepAwake)
                }
            }
            GenericSubsections(store: store, section: .general, places: places)
            PitonSection(Self.about, anchor: Self.about) {
                if let daemon = store.daemon {
                    PitonSettingRow("Version", value: daemon.version)
                    PitonSettingRow("Live Sessions", value: "\(daemon.sessions)")
                } else {
                    PitonSettingRow("Version", value: "Not connected")
                }
            }
        }
        .settingsProblems(store)
    }
}

/// Where this device stands with its host: what Connection shows above the host's own settings.
enum ConnectionPlace {
    /// The Mac: its role, and the host's address when it's a client; `change` goes back to onboarding.
    case mac(role: MacRole?, hostAddress: String, change: () -> Void)
    /// An iPhone or iPad: the host's address and port, edited here.
    case device(host: Binding<String>, port: Binding<Int>)
    /// A section that isn't Connection.
    case none
}

/// How this device reaches Piton (its status; the Mac's role, or a device's host address), and how others reach the
/// host (Tailscale, from the host's settings).
public struct ConnectionSettings: View {
    let store: Store?
    let place: ConnectionPlace
    @Binding var subsection: String?
    var chips = false

    static let status = "Status"
    static let thisMac = "This Mac"
    static let hostAddress = "Host Address"

    #if os(iOS)
        /// The first run on a device: no host yet, only its address.
        public init(host: Binding<String>, port: Binding<Int>) {
            store = nil
            place = .device(host: host, port: port)
            _subsection = .constant(nil)
        }
    #endif

    init(store: Store?, place: ConnectionPlace, subsection: Binding<String?>, chips: Bool) {
        self.store = store
        self.place = place
        _subsection = subsection
        self.chips = chips
    }

    /// The subsections this view adds before the host's own.
    static func ownAnchors(_ place: ConnectionPlace) -> [PageAnchor] {
        switch place {
        case .mac: [status, thisMac].map { PageAnchor(id: $0, title: $0) }
        case .device: [status, hostAddress].map { PageAnchor(id: $0, title: $0) }
        case .none: [PageAnchor(id: status, title: status)]
        }
    }

    public var body: some View {
        let places = SettingsPlaces(store?.daemon?.settings ?? [], section: .connection)
        PitonPage(
            "Connection", lead: SettingsSection.connection.lead,
            anchors: SettingsPage.anchors(.connection, store: store, connection: place), selection: $subsection,
            chips: chips
        ) {
            PitonSection(Self.status, anchor: Self.status) {
                PitonSettingRow("Connected To", value: status)
            }
            switch place {
            case .mac(let role, let hostAddress, let change):
                PitonSection(
                    Self.thisMac,
                    description: "A host runs your agents; a client connects to another host over Tailscale.",
                    anchor: Self.thisMac
                ) {
                    PitonSettingRow("Role", value: Self.describe(role, hostAddress))
                    PitonSettingRow(
                        "Change Role",
                        trailing: .control(
                            Button("Change…", action: change).buttonStyle(PitonButton(.outline, size: .s))))
                }
            case .device(let host, let port):
                HostAddressSection(host: host, port: port)
            case .none:
                EmptyView()
            }
            if let store {
                GenericSubsections(store: store, section: .connection, places: places)
            }
        }
        .settingsProblems(store)
    }

    private var status: String {
        guard let store else { return "Not set up" }
        switch store.link {
        case .connected: return store.endpoint.label
        case .offline: return "No network"
        case .connecting: return "Connecting…"
        case .unresponsive: return "Not answering…"
        case .retrying(let error, _, _): return "Reconnecting: \(error)"
        }
    }

    static func describe(_ role: MacRole?, _ hostAddress: String) -> String {
        switch role {
        case .host: "Host"
        case .client: "Client of \(hostAddress)"
        case nil: "Not set up"
        }
    }
}

/// A device's host address: where it reaches the daemon over the tailnet. Saved with Connect (or Save), so a half-typed
/// address never replaces the one in use.
struct HostAddressSection: View {
    @Binding var host: String
    @Binding var port: Int
    @State private var draftHost = ""
    @State private var draftPort = 7357

    var body: some View {
        PitonSection(
            ConnectionSettings.hostAddress,
            description:
                "Your Mac's MagicDNS name or 100.x address. Piton on the Mac accepts only devices on your Tailscale account.",
            anchor: ConnectionSettings.hostAddress
        ) {
            PitonSettingRow("Address", trailing: .control(address))
            PitonSettingRow(
                "Port", trailing: .control(PitonStepper("Port", value: $draftPort, in: 1...65535)))
            PitonSettingRow(
                host.isEmpty ? "Connect" : "Save",
                trailing: .control(
                    Button(host.isEmpty ? "Connect" : "Save") {
                        host = trimmed
                        port = draftPort
                    }
                    .buttonStyle(PitonButton(.filled, size: .s))
                    .disabled(trimmed.isEmpty || (trimmed == host && draftPort == port))))
        }
        .onAppear {
            draftHost = host
            draftPort = port
        }
    }

    private var address: some View {
        PitonTextField("my-mac.example.ts.net", text: $draftHost, mono: true)
            .frame(maxWidth: 260)
            #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .keyboardType(.URL)
            #endif
    }

    private var trimmed: String { draftHost.trimmingCharacters(in: .whitespaces) }
}

#if os(macOS)
    /// The Mac's Settings window (⌘,): a sidebar of sections, in System Settings' geometry.
    public struct MacSettings: View {
        let store: Store
        @Binding var role: MacRole?
        @Binding var hostAddress: String
        @Environment(\.dismiss) private var dismiss

        public init(store: Store, role: Binding<MacRole?>, hostAddress: Binding<String>) {
            self.store = store
            _role = role
            _hostAddress = hostAddress
        }

        public var body: some View {
            SettingsSplit(
                sections: settingsSections(store), sidebarWidth: Self.sidebarWidth,
                anchors: { SettingsPage.anchors($0, store: store, connection: connection) }
            ) { section, subsection in
                SettingsPage(section: section, store: store, connection: connection, subsection: subsection)
            }
            // A fixed width (taller is fine), as System Settings has; the scene sizes the window to it. A window sized to
            // its content opens at its minimum height, so the minimum is the height it should open at.
            .frame(width: Self.width)
            .frame(minHeight: Self.minHeight)
            // Esc closes the window, as in System Settings. It arrives as the responder chain's cancel, so a field
            // or open menu that handles Esc itself (clearing a search, closing a picker) gets it first. A key that
            // reaches no focused view never becomes the chain's cancel (a list editor's draft field that took focus,
            // then went away), so the window's own key monitor closes it too (`SettingsEscape`).
            .onExitCommand { dismiss() }
            .background(SettingsEscape { dismiss() })
            .settingsOverlays(store)
            .pitonTheme(store.theme)
        }

        private var connection: ConnectionPlace {
            .mac(role: role, hostAddress: hostAddress, change: { role = nil })
        }

        /// Wider than System Settings (715): a page's rows carry controls beside their labels (Keyboard's keycap fields
        /// and row actions), and the page uses up to `PitonPage`'s readable width. The sidebar is System Settings'.
        private static let width: CGFloat = 860
        private static let sidebarWidth: CGFloat = 215
        /// Tall enough for the sidebar's sections and a page's first subsections.
        private static let minHeight: CGFloat = 800
    }

    /// Esc closing the Settings window when nothing in it takes the key: no view has focus (a draft field that had it
    /// went away), so `onExitCommand` never sees it. It runs after the focused view and any open menu (the window's
    /// menu monitor and the views come first), and only when the key isn't handled: a field's own Esc still wins.
    private struct SettingsEscape: NSViewRepresentable {
        let close: () -> Void
        /// The window's menus and dialogs (`SettingsOverlays`): Esc closes the topmost of them before the window.
        @Environment(ActionHandler.self) private var actions

        func makeNSView(context: Context) -> EscapeView {
            let view = EscapeView()
            view.close = close
            view.modals = actions.modals
            return view
        }

        func updateNSView(_ view: EscapeView, context: Context) {
            view.close = close
            view.modals = actions.modals
        }

        final class EscapeView: NSView {
            var close: (() -> Void)?
            var modals: ModalStack?
            private var monitor: Any?

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                guard let window else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self, weak window] event in
                    // Esc with no modifiers, in this window, while nothing in it holds focus: the window's own key.
                    guard let self, let window, event.window === window, event.keyCode == 53,
                        event.modifierFlags.intersection(.deviceIndependentFlagsMask).isEmpty,
                        window.firstResponder === window || window.firstResponder == nil
                    else { return event }
                    MainActor.assumeIsolated {
                        if self.modals?.closeTop() != true { self.close?() }
                    }
                    return nil
                }
            }

            override func removeFromSuperview() {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                super.removeFromSuperview()
            }
        }
    }
#endif

#if os(iOS)
    /// The phone's Settings tab: every section as a row under its group, in its own navigation stack, pushing the
    /// section's page.
    public struct PhoneSettings: View {
        let store: Store
        @Binding var host: String
        @Binding var port: Int
        /// The pages pushed: a tap on a section's row pushes it.
        @State private var path: [SettingsSection] = []
        @Environment(\.theme) private var theme

        public init(store: Store, host: Binding<String>, port: Binding<Int>) {
            self.store = store
            _host = host
            _port = port
        }

        public var body: some View {
            NavigationStack(path: $path) { list }
                .settingsOverlays(store)
        }

        private var list: some View {
            PitonPage("Settings") {
                ForEach(groups, id: \.0) { title, sections in
                    PitonSection(title) {
                        ForEach(sections) { info in
                            // The row's own tap pushes the page: a navigation link around it took no taps once the
                            // row stopped taking them for itself.
                            PitonSettingRow(info.title, symbol: .system(info.section.systemImage), navigation: nil) {
                                path.append(info.section)
                            }
                        }
                    }
                    .dividers(.underTitle(theme.settingTitleLeading))
                }
            }
            .navigationDestination(for: SettingsSection.self) { section in
                PhonePage(section: section, store: store, connection: .device(host: $host, port: $port))
            }
        }

        private var groups: [(String, [SettingsSectionInfo])] {
            settingsSections(store).reduce(into: []) { groups, info in
                if groups.last?.0 == info.groupTitle {
                    groups[groups.count - 1].1.append(info)
                } else {
                    groups.append((info.groupTitle, [info]))
                }
            }
        }
    }

    /// A section's page pushed on the phone, with its subsections as chips under the title.
    private struct PhonePage: View {
        let section: SettingsSection
        let store: Store
        let connection: ConnectionPlace
        @State private var subsection: String?

        var body: some View {
            SettingsPage(
                section: section, store: store, connection: connection, subsection: $subsection, chips: true)
        }
    }

    /// One of a device's settings sections in the iPad's settings mode.
    struct DeviceSettingsSection: View {
        let section: SettingsSection
        let store: Store
        @Binding var host: String
        @Binding var port: Int
        @Binding var subsection: String?

        var body: some View {
            SettingsPage(
                section: section, store: store, connection: .device(host: $host, port: $port),
                subsection: $subsection
            )
            // The split view's detail has a navigation bar: the section's title goes there, as in iPad Settings.
            .environment(\.pageTitlePlace, .navigationBar)
        }
    }
#endif
