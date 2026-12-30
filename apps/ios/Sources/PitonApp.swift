import PitonKit
import PitonUI
import SwiftUI

/// The iOS app: reaches the Mac's daemon over the tailnet WebSocket. The Mac's address is a device setting (Settings >
/// Connection): its MagicDNS name, e.g. `my-mac.example.ts.net`, or its 100.x address.
@main
struct PitonApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    private let connection = Connection.shared

    init() {
        // Fonts the user imported in Settings > Appearance.
        FontLibrary.registerImported()
    }

    var body: some Scene {
        WindowGroup {
            Group {
                if let store = connection.store {
                    RemoteRoot(store: store, address: connection.setting)
                        .id(ObjectIdentifier(store))
                } else {
                    // First run: nothing to connect to until the Mac's address is set. No store yet: this device's
                    // cached theme. `RemoteRoot` applies its store's, the only theme above the session UI.
                    NavigationStack {
                        ConnectionSettings(address: connection.setting)
                    }
                    .pitonTheme(ThemeCache().theme())
                }
            }
        }
        // The app's actions with their shortcuts: the menu bar and the ⌘-hold overlay with a keyboard.
        .commands { AppCommands() }
    }
}

/// The app's connections (`HostConnections`), and the one store that follows the current one: a new address stops the old
/// store, which would otherwise keep reconnecting to the old Mac. Owned by the app, not a window: iOS starts the app for
/// a reply from a notification, with no window at all.
@MainActor
@Observable
final class Connection {
    static let shared = Connection()

    private(set) var store: Store?
    let connections = HostConnections()

    private init() {
        connect()
    }

    /// The current connection's address; nil before a device's first.
    private var address: HostAddress? {
        switch connections.current?.route {
        case .remote(let address): address
        case .thisMac, nil: nil
        }
    }

    /// The address in use, for the settings that change it.
    var setting: HostAddressSetting {
        HostAddressSetting(address) { self.use($0) }
    }

    private func use(_ address: HostAddress) {
        connections.connect(to: .remote(address: address))
        connect()
    }

    private func connect() {
        guard let current = connections.current else { return }
        let endpoint = current.route.endpoint()
        guard store?.endpoint != endpoint else { return }
        if let old = store {
            Task {
                // What it hasn't sent waits on the device for its own host.
                await old.flushUnsent()
                await DeviceNotifications.shared.left(old)
                old.stop()
            }
        }
        let store = Store(endpoint: endpoint, client: UIDevice.current.name, device: .current, unsent: .device)
        self.store = store
        connections.follow(store, connection: current.id)
    }
}

/// The app over one store, connected from when it's first shown.
///
/// The layout follows the window's width. Wide (an iPad, side by side): one split view, its sidebar switching between
/// the sessions and the settings sections (a switcher at its bottom), the content beside it. Compact (the iPhone, a
/// narrow iPad window): two tabs, Sessions and Settings.
struct RemoteRoot: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.horizontalSizeClass) private var width
    let store: Store
    let address: HostAddressSetting
    @State private var tab = PhoneTab.sessions

    private enum PhoneTab: Hashable {
        case sessions, settings
    }

    var body: some View {
        layout
            // The link over every screen, the tabs and the split view alike.
            .linkNotice(store)
            .pitonTheme(store.theme)
            .onAppear { store.start() }
            .onChange(of: scenePhase, initial: true) { _, phase in
                let version =
                    Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "unknown"
                let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "unknown"
                AppLogging.shared.record(
                    "app.phase=\(String(describing: phase)) version=\(version) build=\(build)",
                    category: "lifecycle", detail: .info)
                store.presence.use = phase == .active ? .active : .away(since: .now)
                switch phase {
                // iOS suspends the app in the background, and its connection can die unnoticed meanwhile.
                case .active: store.wake(.foreground)
                // Suspended soon after, and maybe ended: everything unsent goes to the device first, with the time a
                // background task gives.
                case .background: leave()
                case .inactive: break
                @unknown default: break
                }
            }
            .onChange(
                of: DeviceNotifications.Reached(store, active: scenePhase == .active), initial: true
            ) { _, reached in
                guard reached.active else { return }
                Task { await DeviceNotifications.shared.reached(reached, over: store) }
            }
            .onChange(of: store.presence.session, initial: true) { _, session in
                guard let session else { return }
                Task { await DeviceNotifications.shared.looking(at: session) }
            }
            // A tapped notification's session is in the Sessions tab.
            .onChange(of: store.requested, initial: true) { _, requested in
                if requested != nil { tab = .sessions }
            }
    }

    /// The app left the screen: the host hears the user isn't looking, and everything unsent goes to the device.
    private func leave() {
        let store = store
        let task = UIApplication.shared.beginBackgroundTask(withName: "piton.unsent")
        Task {
            await store.flushUnsent()
            await store.flushPresence()
            if task != .invalid { UIApplication.shared.endBackgroundTask(task) }
        }
    }

    @ViewBuilder private var layout: some View {
        switch width {
        case .regular?:
            RootView(store: store, address: address)
        case .compact?, nil:
            tabs
        @unknown default:
            tabs
        }
    }

    private var tabs: some View {
        TabView(selection: $tab) {
            Tab("Sessions", systemImage: "bubble.left.and.text.bubble.right", value: PhoneTab.sessions) {
                RootView(store: store)
            }
            Tab("Settings", systemImage: "gearshape", value: PhoneTab.settings) {
                PhoneSettings(store: store, address: address)
            }
        }
    }
}
