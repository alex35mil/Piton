import PitonKit
import PitonUI
import SwiftUI
import SystemConfiguration

/// The macOS app: a window with the session list and conversations, a Settings window (⌘,), and a menu bar item with
/// keep-awake. On first launch it asks what this Mac does (`Onboarding`): a host's app connects to its own daemon's
/// socket; a client's connects to another host over the tailnet, like the phone.
@main
struct PitonApp: App {
    /// The role and the host's address, and the one connection that follows them. Owned by the app, not a window:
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
        WindowGroup(id: "main") {
            Group {
                if let store = connection.store {
                    RootView(store: store).linkNotice(store)
                } else {
                    Onboarding(role: connection.roleBinding, hostAddress: connection.hostAddressBinding)
                }
            }
            .frame(minWidth: 720, minHeight: 480)
            .pitonTheme(connection.store?.theme ?? ThemeCache().theme())
        }
        // No title bar: each column draws its own top row (`WindowHeader`), the sidebar's with New Session and its
        // toggle, a session's with its heading on the conversation column. The traffic lights float over the corner.
        .windowStyle(.hiddenTitleBar)
        // The app's actions with their shortcuts; New Session replaces New Window.
        .commands { AppCommands() }
        Settings {
            if let store = connection.store {
                MacSettings(store: store, role: connection.roleBinding, hostAddress: connection.hostAddressBinding)
                    .linkNotice(store)
            } else {
                Onboarding(role: connection.roleBinding, hostAddress: connection.hostAddressBinding)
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
                SetUpPrompt()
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
}

/// What this Mac does and where the app connects. The role and the host's address are kept in `UserDefaults`
/// (`MacRole.defaultsKey`, `hostAddress`, `hostPort`); setting either replaces the store: the old one is stopped
/// (it would otherwise keep reconnecting to the old host) and one for the new endpoint starts.
@MainActor
@Observable
final class Connection {
    private(set) var store: Store?
    private(set) var role: MacRole? {
        didSet { save() }
    }
    private(set) var hostAddress: String {
        didSet { save() }
    }
    private let hostPort: Int
    private let defaults = UserDefaults.standard
    /// Watches whether the user is at this Mac and what the host says, for as long as the app runs: with no window too.
    @ObservationIgnored private var watching: Task<Void, Never>?
    /// What notifications were last told.
    @ObservationIgnored private var reached: DeviceNotifications.Reached?
    @ObservationIgnored private var looking: SessionKey?

    init() {
        // Piton Dev is only ever its own daemon's app: nothing to ask.
        role =
            switch Instance.current {
            case .installed: defaults.string(forKey: MacRole.defaultsKey).flatMap(MacRole.init(rawValue:))
            case .dev: .host
            }
        hostAddress = defaults.string(forKey: "hostAddress") ?? ""
        hostPort = defaults.object(forKey: "hostPort") as? Int ?? Instance.installed.port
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

    var roleBinding: Binding<MacRole?> {
        Binding(get: { self.role }, set: { self.role = $0 })
    }

    var hostAddressBinding: Binding<String> {
        Binding(get: { self.hostAddress }, set: { self.hostAddress = $0 })
    }

    private func save() {
        defaults.set(role?.rawValue, forKey: MacRole.defaultsKey)
        defaults.set(hostAddress, forKey: "hostAddress")
        connect()
    }

    /// Where the app connects: this Mac's daemon (host), another host (client), or nowhere yet.
    private var endpoint: Endpoint? {
        switch role {
        case .host: Instance.current.endpoint()
        case .client:
            hostAddress.isEmpty ? nil : URL(string: "ws://\(hostAddress):\(hostPort)").map { .remote(url: $0) }
        case nil: nil
        }
    }

    private func connect() {
        let endpoint = endpoint
        guard store?.endpoint != endpoint else { return }
        // Registered again even when the new address reaches the same host.
        reached = nil
        if let old = store {
            Task {
                await DeviceNotifications.shared.left(old)
                old.stop()
            }
        }
        // The Mac's own name (System Settings > General > About), so the host can tell two Macs apart. From the system
        // configuration store: no network lookups, unlike `Host.current()`.
        let name = (SCDynamicStoreCopyComputerName(nil, nil) as String?) ?? "Mac"
        store = endpoint.map {
            Store(endpoint: $0, client: name, device: .mac, unsent: .device)
        }
        store?.start()
    }
}

/// The menu bar before setup: a way to the window that sets it up.
struct SetUpPrompt: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Piton isn't set up yet.")
            Button("Open Piton") {
                openWindow(id: "main")
                NSApp.activate()
            }
        }
        .padding()
        .frame(width: 280, alignment: .leading)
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
