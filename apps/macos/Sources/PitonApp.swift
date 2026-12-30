import PitonKit
import PitonUI
import SwiftUI
import SystemConfiguration

/// The macOS app: a window with the session list and conversations, a Settings window (⌘,), and a menu bar item with
/// keep-awake. On first launch, and only then, a small window asks what this Mac does before any of them (`Onboarding`): a
/// host's app connects to its own daemon's socket; a client's connects to another host over the tailnet, like the phone.
@main
struct PitonApp: App {
    /// What this Mac is set up as, and the one connection that follows it. Owned by the app, not a window:
    /// changing the role from Settings with the main window closed reconnects too.
    @State private var connection: Connection
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    init() {
        // Made here, once, for both. A `@State` default read in `init` makes a new object at each read: the delegate
        // would hold another connection than the window's, and its empty unsent work would replace the window's on disk.
        let connection = Connection()
        _connection = State(initialValue: connection)
        AppDelegate.connection = connection
    }

    var body: some Scene {
        WindowGroup(id: Self.main) {
            Group {
                if let store = connection.store {
                    // Another store starts the window over: what it keeps (the selection, its actions) is the old
                    // host's.
                    RootView(store: store).id(ObjectIdentifier(store)).linkNotice(store)
                } else {
                    // Opened before there's anything to show in it: a window macOS restored, a click in the Dock.
                    InPlaceOf(Self.main, opens: Self.welcome)
                }
            }
            .frame(minWidth: 720, minHeight: 480)
            .pitonTheme(connection.store?.theme ?? ThemeCache().theme())
        }
        // No title bar: each column draws its own top row (`WindowHeader`), the sidebar's with New Session and its
        // toggle, a session's with its heading on the conversation column. The traffic lights float over the corner.
        .windowStyle(.hiddenTitleBar)
        .defaultLaunchBehavior(connection.store == nil ? .suppressed : .automatic)
        // The app's actions with their shortcuts; New Session replaces New Window.
        .commands { AppCommands() }
        Window("Welcome to Piton", id: Self.welcome) {
            Group {
                if connection.store == nil {
                    Onboarding(setup: connection.hostSetup, lastAddress: connection.lastAddress) {
                        connection.use($0)
                    }
                } else {
                    // Set up: Piton's own window takes its place.
                    InPlaceOf(Self.welcome, opens: Self.main)
                }
            }
            .pitonTheme(ThemeCache().theme())
        }
        .windowStyle(.hiddenTitleBar)
        // As tall as what onboarding shows, and it follows as that changes.
        .windowResizability(.contentSize)
        .defaultPosition(.center)
        .defaultLaunchBehavior(connection.store == nil ? .presented : .suppressed)
        .restorationBehavior(.disabled)
        // Not in the Window menu: it's only for a Mac that isn't set up.
        .commandsRemoved()
        Settings {
            if let store = connection.store, let mac = connection.mac {
                MacSettings(store: store, connection: mac).linkNotice(store)
            } else {
                NotSetUp()
            }
        }
        // No title bar, as the main window: the sidebar's and the page's top rows sit under the traffic lights.
        .windowStyle(.hiddenTitleBar)
        // The window follows MacSettings' fixed width; only its height resizes.
        .windowResizability(.contentSize)
        MenuBarExtra {
            if let store = connection.store {
                MenuBarContent(store: store)
            } else {
                NotSetUp()
            }
        } label: {
            // Piton Dev's differs, so the two apps' items can be told apart.
            switch Instance.current {
            case .installed:
                Image(systemName: connection.store?.daemon?.awake == true ? "cup.and.saucer.fill" : "cup.and.saucer")
            case .dev:
                Image(systemName: "hammer")
            }
        }
        .menuBarExtraStyle(.window)
    }

    /// The windows' ids.
    private static let main = "main"
    static let welcome = "welcome"
}

/// A window that isn't the one to show now: opens the one that is and closes itself.
private struct InPlaceOf: View {
    let id: String
    let other: String
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow

    init(_ id: String, opens other: String) {
        self.id = id
        self.other = other
    }

    var body: some View {
        Color.clear.onAppear {
            openWindow(id: other)
            dismissWindow(id: id)
        }
    }
}

/// The app's connections (`HostConnections`), and the one store that follows the current one. Another route replaces the
/// store: the old one is stopped (it would otherwise keep reconnecting to the old host) and one for the new endpoint
/// starts. Once there's a connection there always is one, and a store with it.
@MainActor
@Observable
final class Connection {
    private(set) var store: Store?
    /// None until this Mac is first set up.
    let connections = SetupSource.connections()
    /// This Mac's setup as a host, checked once for every window.
    let hostSetup = SetupSource.hostSetup()
    /// Watches whether the user is at this Mac and what the host says, for as long as the app runs: with no window too.
    @ObservationIgnored private var watching: Task<Void, Never>?
    /// What notifications were last told.
    @ObservationIgnored private var reached: DeviceNotifications.Reached?
    @ObservationIgnored private var looking: SessionKey?

    init() {
        connect()
        watching = Task { [weak self] in
            while !Task.isCancelled {
                self?.look()
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    private func look() {
        guard let store else { return }
        let use = Self.use
        // Set only when it changes: views follow the store.
        switch (store.presence.use, use) {
        case (.active, .active), (.away, .away): break
        case (.active, .away), (.away, .active): store.presence.use = use
        }
        let reached = DeviceNotifications.Reached(store, active: NSApp?.isActive == true)
        if reached != self.reached {
            self.reached = reached
            Task { await DeviceNotifications.shared.reached(reached, over: store) }
        }
        if store.presence.session != looking {
            looking = store.presence.session
            if let looking { Task { await DeviceNotifications.shared.looking(at: looking) } }
        }
    }

    /// The app quits: its user leaves whatever it shows.
    func leave() {
        watching?.cancel()
        store?.presence.use = .away(since: Self.lastInput)
    }

    /// In use while the app is in front and its user is there: a window left open stays in front when they walk away.
    private static var use: Presence.Use {
        let input = lastInput
        let there = NSApp?.isActive == true && -input.timeIntervalSinceNow < Presence.idleLimit
        return there ? .active : .away(since: input)
    }

    /// The user's last keyboard or mouse input on this Mac, in any app.
    private static var lastInput: Date {
        guard let any = CGEventType(rawValue: ~0) else { return .distantPast }
        return Date(
            timeIntervalSinceNow: -CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: any))
    }

    /// The last host this Mac was a client of.
    var lastAddress: HostAddress? { connections.lastAddress }

    /// The connection as Settings shows and changes it; nil until there's one.
    var mac: MacConnection? {
        guard let route = connections.current?.route else { return nil }
        return MacConnection(route: route, lastAddress: lastAddress, hostSetup: hostSetup) { self.use($0) }
    }

    /// Sets this Mac up, or changes where the app connects.
    func use(_ route: HostRoute) {
        connections.connect(to: route)
        connect()
    }

    private func connect() {
        guard let current = connections.current else { return }
        let endpoint = current.route.endpoint()
        guard store?.endpoint != endpoint else { return }
        // Registered again even when the new address reaches the same host.
        reached = nil
        if let old = store {
            Task {
                // What it hasn't sent waits on this Mac for its own host.
                await old.flushUnsent()
                await DeviceNotifications.shared.left(old)
                old.stop()
            }
        }
        // The Mac's own name (System Settings > General > About), so the host can tell two Macs apart. From the system
        // configuration store: no network lookups, unlike `Host.current()`.
        let name = (SCDynamicStoreCopyComputerName(nil, nil) as String?) ?? "Mac"
        let store = Store(endpoint: endpoint, client: name, device: .mac, unsent: .device)
        self.store = store
        connections.follow(store, connection: current.id)
        store.start()
    }
}

/// The menu bar and Settings before this Mac is set up: the way to the window that does it.
struct NotSetUp: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        SetUpPrompt {
            // The app has one of it: an open one comes to the front.
            openWindow(id: PitonApp.welcome)
            NSApp.activate()
        }
        .pitonTheme(ThemeCache().theme())
    }
}

struct MenuBarContent: View {
    let store: Store

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            KeepAwakeToggle(store: store)
            Divider()
            HStack {
                Text("\(store.sessions.count) live session\(store.sessions.count == 1 ? "" : "s")")
                    .foregroundStyle(.secondary)
                Spacer()
                SettingsLink {
                    Text("Settings…")
                }
                Button("Open Piton") {
                    NSApp.activate()
                }
            }
            .font(.callout)
            if let version = store.daemon?.version {
                Text("Piton \(version)")
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
        }
        .padding()
        .frame(width: 280)
    }
}
