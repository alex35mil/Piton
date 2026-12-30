import PitonKit
import SwiftUI

/// Settings: the daemon lists its sections in order (`DaemonState.settingsSections`, or the bundled copy before any host),
/// each under its group, and places every setting in one (`Setting.place`). The containers differ: a sidebar of sections
/// in the Mac's Settings window (`SettingsSplit`) and in the iPad's app window (RootView's settings mode), a list that
/// pushes sections in the phone's Settings tab. Each section is one page (`SettingsPage`), shared by every platform.
extension SettingsSection {
    /// Its symbol in the section list.
    var symbol: PitonSymbol {
        switch self {
        case .general: .system("gearshape")
        case .connection: .system("network")
        case .appearance: .system("paintpalette")
        case .workspace: .system("rectangle.split.3x1")
        case .keyboard: .system("keyboard")
        case .projects: .system("folder")
        case .sessions: .system("bubble.left.and.text.bubble.right")
        case .chats: .system("ellipsis.bubble")
        case .workflows: .system("arrow.triangle.branch")
        case .sandbox: .system("shield.lefthalf.filled")
        case .workers: .system("square.on.square.dashed")
        case .pi: .pi
        case .integrations: .system("puzzlepiece.extension")
        case .logging: .system("waveform.path.ecg")
        }
    }

    /// One line under the page's title.
    var lead: String {
        switch self {
        case .general: "This host's state."
        case .connection: "How this device reaches Piton, and how others reach the host."
        case .appearance: "How the apps look. Any setting can differ per device."
        case .workspace: "What the session list and a session show."
        case .keyboard: "Shortcuts for the app's actions."
        case .projects: "Where your projects are, and the ones you're offered first."
        case .sessions: "What sessions start with, what you flag them with, and when they wait for you."
        case .chats: "Standing conversations: the Assistant's, each project's, and each workstream's."
        case .workflows: "How Epics and Tasks run. A project's files set its tracker and forge."
        case .sandbox: "What sandboxed sessions may do. Projects can override any of it."
        case .workers: "Agents that each work in a clone of the project."
        case .integrations: "Tools the host runs every session through, and Piton's MCP server."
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
    /// The subsection `setting` is placed in: its title and caption from the daemon.
    @MainActor init(
        placing setting: Setting, store: Store, @ViewBuilder rows: @escaping () -> Rows,
        @ViewBuilder advanced: @escaping () -> Advanced
    ) {
        let place = setting.place
        self.init(
            place.subsection, caption: settingsCaption(place.section, place.subsection, store),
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
    /// Settings' menus, tooltips, and dialogs open over this view (`SettingsOverlays`), and its pages show refused
    /// changes.
    fileprivate func settingsOverlays(_ store: Store) -> some View {
        modifier(SettingsOverlays(store: store))
            .settingsProblems(store)
    }

    /// The Mac's Settings window over `store`. Its overlays and pages act on the store they were made for, so another
    /// store makes them again; what the window keeps through that (the section) is its own.
    func settingsWindow(_ store: Store) -> some View {
        settingsOverlays(store).id(ObjectIdentifier(store))
    }
}

/// The section the Settings window and the iPad show. Each choice is a new visit, the section shown now included: the
/// container starts its navigation stack over for it, so choosing a section always leads to its first page.
struct SettingsSelection: Hashable {
    private(set) var section: SettingsSection = .general
    private var visit = 0

    mutating func choose(_ section: SettingsSection) {
        self.section = section
        visit += 1
    }
}

/// The section list in a sidebar: each group's label and its sections as rows. It never unfolds, so the rows keep their
/// places as the selection moves. A click or tap selects; ↑ and ↓ move between sections on a keyboard. The Mac's Settings window has its own
/// split view (`SettingsSplit`); the iPad shows it in the app's split view, in place of the sessions.
struct SettingsSidebar: View {
    let sections: [SettingsSectionInfo]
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
                            selection.choose(info.section)
                        } label: {
                            PitonRow(info.title, symbol: info.section.symbol, selected: selected)
                                .text(.settings)
                        }
                        .buttonStyle(.plain)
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
        selection.choose(order[next])
        return .handled
    }
}

/// Settings as a sidebar of sections with the chosen one beside it, as in System Settings: the Mac's Settings window. The
/// sidebar is laid out at `sidebarWidth` beside the page, not in a split view: the window has nothing a split view adds
/// (collapsing, resizing columns), and the split view took the column's width only as a preference, narrowing it until
/// names were cut off. `content` is a section's page, in a navigation stack for the pages it pushes (the theme's
/// parts, a font list).
struct SettingsSplit<Content: View>: View {
    let sections: [SettingsSectionInfo]
    let sidebarWidth: CGFloat
    @Binding var selection: SettingsSelection
    @ViewBuilder let content: (SettingsSection) -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                #if os(macOS)
                    // The window has no title bar: the sidebar's top row is the traffic lights' room, and drags the
                    // window.
                    WindowHeader(trafficLights: true) { Spacer(minLength: 0) }
                #endif
                SettingsSidebar(sections: sections, selection: $selection)
            }
            .frame(width: sidebarWidth)
            .background(theme.surface(.base))
            PitonDivider(axis: .vertical)
            NavigationStack {
                content(selection.section)
            }
            .id(selection)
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

/// One section's page on any device: the views of its own a section has, else its settings as the shared rows and editors,
/// grouped by the daemon's subsections.
struct SettingsPage: View {
    let section: SettingsSection
    let store: Store
    let connection: ConnectionPlace

    var body: some View {
        // A section of the host's settings waits for the host's state: until the daemon has reported it (connecting, or
        // the host lost), it says so instead of showing an empty page. General, Connection, Keyboard, and Logging have
        // rows of their own without it; Appearance says so itself.
        switch (section, store.daemon) {
        case (.general, _):
            GeneralSettings(store: store)
        case (.connection, _):
            ConnectionSettings(store: store, place: connection)
        case (.appearance, _):
            ThemeSettings(store: store)
        case (.keyboard, _):
            KeyboardSettings(store: store)
        case (.logging, _):
            LoggingPage(store: store)
        case (.workspace, .some), (.projects, .some), (.sessions, .some), (.chats, .some), (.workflows, .some),
            (.sandbox, .some),
            (.workers, .some),
            (.integrations, .some),
            (.pi, .some):
            GenericSettings(store: store, section: section) { EmptyView() }
        case (.workspace, nil), (.projects, nil), (.sessions, nil), (.chats, nil), (.workflows, nil), (.sandbox, nil),
            (.workers, nil),
            (.integrations, nil),
            (.pi, nil):
            NotConnectedPage(section: section, store: store)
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
        /// The session widget the subsection is about, when it is: the daemon gives all its settings the same one.
        var widget: String? { (basic + advanced).first?.place.widget }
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

    private init(subsections: [Subsection]) {
        self.subsections = subsections
    }

    func subsection(_ title: String) -> Subsection? {
        subsections.first { $0.title == title }
    }

    /// The other subsections, for a page that draws the one titled `title` itself.
    func without(_ title: String) -> SettingsPlaces {
        SettingsPlaces(subsections: subsections.filter { $0.title != title })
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

    public init(store: Store) {
        self.store = store
    }

    public var body: some View {
        let places = SettingsPlaces(store.daemon?.settings ?? [], section: .general, drawn: [Store.keepAwakeKey])
        PitonPage("General", lead: SettingsSection.general.lead) {
            SettingsFileError(store: store)
            if let keepAwake = store.daemon?.setting(.host, Store.keepAwakeKey) {
                // The rest of its subsection's rows follow it, in the same panel.
                let title = keepAwake.place.subsection
                let beside = places.subsection(title)
                PitonSection(placing: keepAwake, store: store) {
                    KeepAwakeToggle(store: store, setting: keepAwake)
                    ForEach(beside?.basic ?? []) { GenericSettingRow(store: store, setting: $0) }
                } advanced: {
                    ForEach(beside?.advanced ?? []) { GenericSettingRow(store: store, setting: $0) }
                }
                GenericSubsections(store: store, section: .general, places: places.without(title))
            }
            PitonSection("About") {
                if let daemon = store.daemon {
                    PitonSettingRow("Version", value: daemon.version)
                    PitonSettingRow("Live Sessions", value: "\(daemon.sessions)")
                } else {
                    PitonSettingRow("Version", value: "Not connected")
                }
            }
        }
    }
}

/// Where this device stands with its host: what Connection shows above the host's own settings.
enum ConnectionPlace {
    #if os(macOS)
        /// The Mac: its role, and the host's address when it's a client.
        case mac(MacConnection)
    #endif
    /// An iPhone or iPad: the host's address, edited here.
    case device(HostAddressSetting)
}

/// The host address in use (none before a device's first), and what puts another in use.
public struct HostAddressSetting {
    let current: HostAddress?
    let save: (HostAddress) -> Void

    public init(_ current: HostAddress?, save: @escaping (HostAddress) -> Void) {
        self.current = current
        self.save = save
    }
}

#if os(macOS)
    /// Where the Mac app connects, for its Settings.
    public struct MacConnection {
        let route: HostRoute
        /// The last host this Mac was a client of.
        let lastAddress: HostAddress?
        let hostSetup: HostSetup
        /// Puts another route in use.
        let apply: (HostRoute) -> Void

        public init(
            route: HostRoute, lastAddress: HostAddress?, hostSetup: HostSetup, apply: @escaping (HostRoute) -> Void
        ) {
            self.route = route
            self.lastAddress = lastAddress
            self.hostSetup = hostSetup
            self.apply = apply
        }
    }

    /// What this Mac does, and for a client, the host it reaches.
    private struct MacConnectionSections: View {
        let mac: MacConnection
        @Environment(ActionHandler.self) private var actions
        @Environment(\.theme) private var theme

        var body: some View {
            PitonSection("This Mac") {
                PitonSettingRow(
                    "Role", description: mac.route.role.explanation,
                    trailing: .control(
                        HStack(spacing: theme.space.m) {
                            Text(mac.route.role.title)
                                .font(theme.typography.data(.settings(.detail)))
                                .foregroundStyle(theme.secondary)
                            Button("Change…") { ChangeRoleDialog.open(in: actions, from: mac) }
                                .buttonStyle(PitonButton(.outline, size: .s))
                        }))
            }
            switch mac.route {
            case .remote(let address):
                HostAddressSection(setting: HostAddressSetting(address) { mac.apply(.remote(address: $0)) })
            case .thisMac:
                EmptyView()
            }
        }
    }
#endif

/// How this device reaches Piton (its status; the Mac's role, or a device's host address), and how others reach the
/// host (Tailscale, from the host's settings).
public struct ConnectionSettings: View {
    let store: Store?
    let place: ConnectionPlace

    #if os(iOS)
        /// The first run on a device: no host yet, only its address.
        public init(address: HostAddressSetting) {
            store = nil
            place = .device(address)
        }
    #endif

    init(store: Store?, place: ConnectionPlace) {
        self.store = store
        self.place = place
    }

    public var body: some View {
        let places = SettingsPlaces(store?.daemon?.settings ?? [], section: .connection)
        PitonPage("Connection", lead: SettingsSection.connection.lead) {
            SettingsFileError(store: store)
            PitonSection("Status") {
                PitonSettingRow("Connected To", value: status)
            }
            switch place {
            #if os(macOS)
                case .mac(let mac):
                    MacConnectionSections(mac: mac)
            #endif
            case .device(let address):
                HostAddressSection(setting: address)
            }
            if let store {
                GenericSubsections(store: store, section: .connection, places: places)
            }
        }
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
}

/// A client's host address: where it reaches the daemon over the tailnet. The address and port are saved together, with
/// Connect (or Save), so a half-typed address never replaces the one in use, and one that can't be an address says so
/// and isn't saved. A compact page shows the one in use, and opens a page to change it.
struct HostAddressSection: View {
    let setting: HostAddressSetting
    @State private var draft: HostAddressDraft
    @Environment(\.settingRowLayout) private var layout

    init(setting: HostAddressSetting) {
        self.setting = setting
        _draft = State(initialValue: HostAddressDraft(setting.current))
    }

    var body: some View {
        PitonSection(
            "Host Address",
            description:
                "The host Mac's MagicDNS name or 100.x address. It accepts only devices on your Tailscale account."
        ) {
            switch layout {
            case .regular:
                PitonSettingRow(
                    "Address", notes: draft.problem.map { [.warning($0)] } ?? [],
                    trailing: .wide(HostAddressField(text: $draft.host), value: .text(draft.host)))
                PitonSettingRow(
                    "Port", trailing: .wide(HostPortStepper(port: $draft.port), value: .text("\(draft.port)")))
                HostAddressSave(setting: setting, draft: draft, done: {})
            case .compact:
                PitonSettingRow(
                    "Address",
                    trailing: .page(setting.current.map { "\($0.host):\($0.port)" } ?? "Not Set") {
                        AnyView(HostAddressPage(setting: setting))
                    })
            }
        }
    }
}

/// An address being edited, apart from the one in use.
struct HostAddressDraft {
    var host: String
    var port: Int
    private let start: HostAddress?

    /// Starting from `address`, or empty with a host's own port.
    init(_ address: HostAddress?) {
        start = address
        host = address?.host ?? ""
        port = address?.port ?? Instance.current.port
    }

    /// What's typed as an address; nil while it isn't one.
    var address: HostAddress? { HostAddress(host: host, port: port) }

    /// The address where only a host is asked for (`HostAddressEntry`): the port it started with goes with that host
    /// alone, and any other host has a host's own, as nothing there shows a port.
    var addressByHost: HostAddress? {
        guard let address else { return nil }
        return address.host == start?.host ? start : HostAddress(host: host, port: Instance.current.port)
    }

    /// Why what's typed can't be an address; nil while nothing is.
    var problem: String? {
        guard address == nil, !host.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return "Use a name or a 100.x address, without spaces or a port."
    }
}

/// The host address where a client is set up (onboarding, the role dialog): the field alone, with what it takes under it.
/// Another port is set in Settings.
struct HostAddressEntry: View {
    @Binding var draft: HostAddressDraft
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            Text("Host Address")
                .font(theme.typography.content(.settings(.header)).weight(.semibold))
                .foregroundStyle(theme.secondary)
            HostAddressField(text: $draft.host)
                .environment(\.settingControlPlace, .page)
            SettingNoteView(
                note: draft.problem.map(SettingNote.warning)
                    ?? .note("The other Mac's MagicDNS name or 100.x address.", nil))
        }
    }
}

/// The host address on a compact page of its own: both fields, saved together; going back drops what wasn't saved.
struct HostAddressPage: View {
    let setting: HostAddressSetting
    @State private var draft: HostAddressDraft
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme

    init(setting: HostAddressSetting) {
        self.setting = setting
        _draft = State(initialValue: HostAddressDraft(setting.current))
    }

    var body: some View {
        PitonPage("Host Address") {
            Group {
                PitonSection("Address") {
                    VStack(alignment: .leading, spacing: theme.space.xs) {
                        HostAddressField(text: $draft.host)
                        if let problem = draft.problem { SettingNoteView(note: .warning(problem)) }
                    }
                    .settingRowFrame()
                }
                PitonSection("Port") { HostPortStepper(port: $draft.port).settingRowFrame() }
            }
            .environment(\.settingControlPlace, .page)
            PitonSection { HostAddressSave(setting: setting, draft: draft, done: { dismiss() }) }
        }
    }
}

/// Puts the draft in use: Connect for a device's first address, else Save, once it's another address.
private struct HostAddressSave: View {
    let setting: HostAddressSetting
    let draft: HostAddressDraft
    let done: () -> Void

    var body: some View {
        PitonSettingRow(
            setting.current == nil ? "Connect" : "Save",
            trailing: .action(.accent) {
                guard let address = draft.address else { return }
                setting.save(address)
                done()
            }
        )
        .disabled(draft.address == nil || draft.address == setting.current)
    }
}

private struct HostPortStepper: View {
    @Binding var port: Int

    var body: some View { PitonStepper("Port", value: $port, in: 1...65535, live: true) }
}

/// The host address's field: as wide as an address on a row, the page's width on its own page.
private struct HostAddressField: View {
    @Binding var text: String
    @Environment(\.settingControlPlace) private var place

    private var maxWidth: CGFloat? {
        switch place {
        case .row: 260
        case .page: nil
        }
    }

    var body: some View {
        PitonTextField("my-mac.example.ts.net", text: $text, mono: true)
            .frame(maxWidth: maxWidth)
            #if os(iOS)
                .keyboardType(.URL)
            #endif
    }
}

#if os(macOS)
    /// The Mac's Settings window (⌘,): a sidebar of sections, in System Settings' geometry.
    public struct MacSettings: View {
        let store: Store
        let connection: MacConnection
        /// The window's, not the store's: another connection (a changed role or address) keeps the section shown.
        @State private var selection = SettingsSelection()
        @Environment(\.dismiss) private var dismiss

        public init(store: Store, connection: MacConnection) {
            self.store = store
            self.connection = connection
        }

        public var body: some View {
            SettingsSplit(
                sections: settingsSections(store), sidebarWidth: Self.sidebarWidth, selection: $selection
            ) { section in
                SettingsPage(section: section, store: store, connection: .mac(connection))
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
            .settingsWindow(store)
            .pitonTheme(store.theme)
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
        let address: HostAddressSetting
        /// The pages pushed: a tap on a section's row pushes it.
        @State private var path: [SettingsSection] = []
        @Environment(\.theme) private var theme

        public init(store: Store, address: HostAddressSetting) {
            self.store = store
            self.address = address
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
                            PitonSettingRow(info.title, symbol: info.section.symbol, navigation: nil) {
                                path.append(info.section)
                            }
                        }
                    }
                    .dividers(.underTitle(theme.settingTitleLeading))
                }
            }
            .navigationDestination(for: SettingsSection.self) { section in
                SettingsPage(section: section, store: store, connection: .device(address))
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

#endif
