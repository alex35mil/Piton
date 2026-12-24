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
                    RemoteRoot(store: store, host: connection.hostBinding, port: connection.portBinding)
                        .id(ObjectIdentifier(store))
                } else {
                    // First run: nothing to connect to until the Mac's address is set. No store yet: this device's
                    // cached theme. `RemoteRoot` applies its store's, the only theme above the session UI.
                    NavigationStack {
                        ConnectionSettings(host: connection.hostBinding, port: connection.portBinding)
                    }
                    .pitonTheme(ThemeCache().theme())
                }
            }
        }
        // The app's actions with their shortcuts: the menu bar and the ⌘-hold overlay with a keyboard.
        .commands { AppCommands() }
    }
}

/// The Mac's address, kept in `UserDefaults`, and the one store that follows it: a new address stops the old store, which
/// would otherwise keep reconnecting to the old Mac. Owned by the app, not a window: iOS starts the app for a reply from
/// a notification, with no window at all.
@MainActor
@Observable
final class Connection {
    static let shared = Connection()

    private(set) var store: Store?
    private var host: String { didSet { save() } }
    private var port: Int { didSet { save() } }
    private let defaults = UserDefaults.standard

    private init() {
        host = defaults.string(forKey: "macHost") ?? ""
        port = defaults.object(forKey: "macPort") as? Int ?? Instance.current.port
        connect()
    }

    var hostBinding: Binding<String> {
        Binding(get: { self.host }, set: { self.host = $0 })
    }

    var portBinding: Binding<Int> {
        Binding(get: { self.port }, set: { self.port = $0 })
    }

    private func save() {
        defaults.set(host, forKey: "macHost")
        defaults.set(port, forKey: "macPort")
        connect()
    }

    private func connect() {
        let endpoint: Endpoint? =
            host.isEmpty ? nil : URL(string: "ws://\(host):\(port)").map { .remote(url: $0) }
        guard store?.endpoint != endpoint else { return }
        if let old = store {
            Task {
                await Notifications.shared.left(old)
                old.stop()
            }
        }
        store = endpoint.map {
            Store(endpoint: $0, client: UIDevice.current.name, device: .current, unsent: .device)
        }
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
    @Binding var host: String
    @Binding var port: Int
    @State private var tab = PhoneTab.sessions

    private enum PhoneTab: Hashable {
        case sessions, settings
    }

    /// What decides whether the device registers for notifications again: the host reached, its notifications turned on, and
    /// the app coming back.
    private struct Reached: Equatable {
        let host: String?
        let notifications: Bool
        let active: Bool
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
                store.presence.inUse = phase == .active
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
                of: Reached(
                    host: store.daemon?.hostID, notifications: store.daemon?.notifications == true,
                    active: scenePhase == .active),
                initial: true
            ) { _, reached in
                guard let host = reached.host, reached.active else { return }
                Task { await Notifications.shared.connected(store, host: host, notifications: reached.notifications) }
            }
            .onChange(of: store.presence.session, initial: true) { _, session in
                guard let session else { return }
                Task { await Notifications.shared.looking(at: session) }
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
            RootView(store: store, settings: .init(host: $host, port: $port))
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
                PhoneSettings(store: store, host: $host, port: $port)
            }
        }
    }
}
