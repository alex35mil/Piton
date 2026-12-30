import Foundation
import UserNotifications

/// Notifications on this device: permission, registering with Apple and the host, what a tap or a reply does, and taking
/// back what the user dealt with elsewhere. What's sent and its text are the host's (`cli/src/notifications/`).
/// The same on every platform: a Mac takes them from the host it's connected to, its own daemon or another Mac's. While
/// push isn't in use, an open Mac app shows them itself (`LocalNotification`): nothing passes a relay or Apple.
@MainActor
public final class DeviceNotifications: NSObject {
    /// What differs between the apps.
    public struct App {
        /// The app's one connection.
        let store: @MainActor () -> Store?
        /// The app's connections, which keep whose notifications this device takes.
        let connections: @MainActor () -> HostConnections?
        /// Whether the app shows notifications itself while push isn't in use: it runs while its user is elsewhere.
        let showsItself: Bool
        /// Asks Apple for this device's token, which comes to the app's delegate.
        let registerWithApple: @MainActor () -> Void
        /// Shows the app's window, when the system doesn't by itself.
        let showWindow: @MainActor () -> Void
        /// The provisioning profile the build was signed with.
        let profile: URL?

        public init(
            store: @escaping @MainActor () -> Store?,
            connections: @escaping @MainActor () -> HostConnections?, showsItself: Bool,
            registerWithApple: @escaping @MainActor () -> Void,
            showWindow: @escaping @MainActor () -> Void, profile: URL?
        ) {
            self.store = store
            self.connections = connections
            self.showsItself = showsItself
            self.registerWithApple = registerWithApple
            self.showWindow = showWindow
            self.profile = profile
        }
    }

    /// What decides whether the device registers again: the host reached, push turned on there, and the app coming back.
    public struct Reached: Equatable {
        public let host: String?
        public let push: Bool
        public let active: Bool

        @MainActor public init(_ store: Store?, active: Bool) {
            host = store?.daemon?.hostID
            push = store?.daemon?.pushNotifications == true
            self.active = active
        }
    }

    private let app: App
    private let center = UNUserNotificationCenter.current()
    private let defaults = UserDefaults.standard
    /// The store registered with, and its host's identity.
    private weak var store: Store?
    /// Apple's token, once it gave one.
    private var token: Data?
    private var counting: Task<Void, Never>?
    /// Takes back what the app showed itself, once its session is read.
    private var reading: Task<Void, Never>?

    public init(app: App) {
        self.app = app
    }

    /// How long a reply may take: iOS gives an app it started for one about 30 seconds.
    private static let replyLimit = Duration.seconds(20)

    /// The app's own id for itself on the host.
    private var device: String {
        if let id = defaults.string(forKey: "notificationsDevice") { return id }
        let id = UUID().uuidString
        defaults.set(id, forKey: "notificationsDevice")
        return id
    }

    /// The host this device takes notifications from. Kept: a reply can start the app with nothing connected yet.
    private var host: String? {
        guard let host = app.connections()?.current?.host, host.takesNotifications else { return nil }
        return host.id
    }

    /// At launch, before any notification is handled: what each kind offers. Every action needs the device unlocked: a
    /// yes runs a command, and a reply can approve a merge.
    public func start() {
        center.delegate = self
        let reply = UNTextInputNotificationAction(
            identifier: "text", title: "Reply", options: [.authenticationRequired], textInputButtonTitle: "Send",
            textInputPlaceholder: "")
        let yes = UNNotificationAction(identifier: "yes", title: "Yes", options: [.authenticationRequired])
        // In front, so it opens the app. It needs the device unlocked by itself.
        let goToChat = UNNotificationAction(identifier: "go_to_chat", title: "Go to Chat", options: [.foreground])
        func category(_ id: String, _ actions: [UNNotificationAction]) -> UNNotificationCategory {
            UNNotificationCategory(identifier: id, actions: actions, intentIdentifiers: [])
        }
        center.setNotificationCategories([
            category("reply", [reply]),
            category("approve", [yes, goToChat]),
            category("open", [goToChat]),
        ])
        // The icon's number while connected is the host's, with no window too. In between, each push carries it, and
        // registering on the next connection sets it again.
        counting = Task { [app] in
            for await badge in Observations({ app.store()?.daemon?.badge }) {
                if let badge { await self.count(badge) }
            }
        }
        guard app.showsItself else { return }
        // A push is taken back by another one; what the app showed itself, by the session list, and by the host when only
        // its question closed.
        reading = Task { [app] in
            for await unread in Observations({ app.store()?.unreadSessions }) {
                if let unread { await self.removeOwn { !unread.contains($0) } }
            }
        }
    }

    private func count(_ badge: Int) async {
        // Refused while the user allows no notifications here.
        try? await center.setBadgeCount(badge)
    }

    /// `store` reached its host. With push turned on there, or in an app that shows notifications itself, the system asks
    /// the user once whether this device may show them; with push, it then registers. Again whenever push is turned on and
    /// whenever the app comes back, since the user may have changed their mind in the system's settings.
    public func reached(_ reached: Reached, over store: Store) async {
        self.store = store
        guard reached.push || app.showsItself, let host = reached.host else { return }
        if app.showsItself {
            store.notify = { [weak self] notification in
                switch notification {
                case .show(let shown): self?.show(shown)
                case .handled(let host, let session, let at):
                    Task { await self?.remove { $0.host == host && $0.session == session && $0.at <= at } }
                }
            }
        }
        let allowed = (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) ?? false
        // Asking takes as long as its user does: the app may connect elsewhere by now.
        guard app.store() === store, let connections = app.connections(), let connection = connections.current else {
            return
        }
        connections.setTakesNotifications(allowed, host: host, connection: connection.id)
        guard allowed else {
            await store.dropNotifications(device: device)
            return
        }
        guard reached.push else { return }
        app.registerWithApple()
        register()
    }

    /// Shows what the host left to this app. A session's newest replaces its last.
    private func show(_ notification: LocalNotification.Shown) {
        guard let data = try? JSONEncoder().encode(notification.payload),
            let payload = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            case .show(let shown)? = PushPayload(userInfo: ["piton": payload])
        else { return }
        let content = UNMutableNotificationContent()
        content.title = notification.title
        content.subtitle = notification.subtitle
        content.body = notification.body
        content.sound = .default
        content.categoryIdentifier = shown.action.category
        content.threadIdentifier = "session-\(shown.session)"
        content.userInfo = ["piton": payload]
        center.add(
            UNNotificationRequest(identifier: Self.own + String(shown.session), content: content, trigger: nil))
    }

    /// What the ids of notifications the app showed itself start with, before their session's key.
    private static let own = "local-session-"

    private func removeOwn(where gone: (SessionKey) -> Bool) async {
        let ids = await center.deliveredNotifications().map(\.request.identifier).filter { id in
            guard id.hasPrefix(Self.own), let session = SessionKey(id.dropFirst(Self.own.count)) else { return false }
            return gone(session)
        }
        if !ids.isEmpty { center.removeDeliveredNotifications(withIdentifiers: ids) }
    }

    /// The app connects to another address from now on (`HostConnections.connect(to:)`, which forgot that this device took
    /// notifications): `store`'s host sends no more here.
    public func left(_ store: Store) async {
        store.notify = nil
        await removeOwn { _ in true }
        await count(0)
        await store.dropNotifications(device: device)
    }

    public func received(token: Data) {
        self.token = token
        register()
    }

    public func gotNoToken(_ error: any Error) {
        AppLogging.shared.record(
            "notifications.no_token error=\(error.localizedDescription)", category: "notifications", detail: .info)
    }

    private func register() {
        guard let token, let host, let topic = Bundle.main.bundleIdentifier else { return }
        #if targetEnvironment(simulator)
            let environment = PushEnvironment.development
        #else
            let environment = PushEnvironment(provisioningProfile: app.profile.flatMap { try? Data(contentsOf: $0) })
        #endif
        store?.takeNotifications(
            .init(device: device, address: PushAddress(token: token, topic: topic, environment: environment)) {
                answer in
                Task {
                    // Applied even when the app heard the same number before: a push may have changed the icon since.
                    await self.count(answer.badge)
                    await self.remove { $0.host == host && !answer.open.contains($0.session) }
                }
            })
    }

    /// The user looks at `session` here: its notifications go.
    public func looking(at session: SessionKey) async {
        await remove { $0.session == session }
    }

    /// A push that shows nothing: the user dealt with a session elsewhere.
    public func received(_ payload: PushPayload) async {
        switch payload {
        case .handled(let host, let session, let at, let badge):
            if host == self.host { await count(badge) }
            await remove { $0.host == host && $0.session == session && $0.at <= at }
        case .show: break
        }
    }

    private func remove(where gone: (ShownNotification) -> Bool) async {
        let ids = await center.deliveredNotifications().compactMap { delivered -> String? in
            guard case .show(let shown)? = PushPayload(userInfo: delivered.request.content.userInfo), gone(shown)
            else { return nil }
            return delivered.request.identifier
        }
        if !ids.isEmpty { center.removeDeliveredNotifications(withIdentifiers: ids) }
    }

    /// Does what the user chose, over the app's store, which connects first when the app was started for this.
    private func act(_ reply: NotificationReply) async {
        let store = app.store()
        store?.start()
        switch reply {
        case .open(let session):
            store?.requested = session
            app.showWindow()
        case .send(let session, let text):
            guard let store else { return }
            switch await store.reply(to: session, text: text, within: Self.replyLimit) {
            case .delivered: break
            case .refused(let reason): say("Reply not sent", reason)
            case .waiting: say(waiting: Instance.current)
            }
        case .approve(let session, let question):
            guard let store else { return }
            switch await store.approve(session, question: question, within: Self.replyLimit) {
            case .delivered: break
            case .refused(let reason): say("Answer not sent", reason)
            case .waiting: say("Answer not sent", "Piton can't be reached. Open it to answer.")
            }
        case .otherHost:
            say("Not sent", "This notification is from a host Piton no longer connects to.")
        case .nothing: break
        }
        // iOS suspends the app right after: what the host hasn't confirmed is on the device first.
        await store?.flushUnsent()
    }

    private func say(waiting instance: Instance) {
        switch instance {
        case .installed: say("Reply waiting", "Piton can't be reached. Your reply goes when it's open and connected.")
        // Piton Dev keeps nothing on a device (`Instance.unsent`).
        case .dev: say("Reply not sent", "Piton Dev can't be reached. Open it and send it again.")
        }
    }

    private func say(_ title: String, _ body: String) {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        center.add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
    }
}

/// These take completion handlers, not the `async` forms: Swift calls those forms' handlers on a background thread, and
/// UIKit ends the app for it.
extension DeviceNotifications: UNUserNotificationCenterDelegate {
    nonisolated public func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler done: @escaping () -> Void
    ) {
        let shown = PushPayload(userInfo: response.notification.request.content.userInfo)
        let chosen: NotificationResponse? =
            switch response.actionIdentifier {
            case UNNotificationDefaultActionIdentifier: .tapped
            case "text": .text((response as? UNTextInputNotificationResponse)?.userText ?? "")
            case "yes": .yes
            case "go_to_chat": .goToChat
            default: nil
            }
        // Called once, on the main actor.
        nonisolated(unsafe) let done = done
        Task { @MainActor in
            if case .show(let shown)? = shown, let chosen { await reply(to: shown, chosen) }
            done()
        }
    }

    private func reply(to shown: ShownNotification, _ response: NotificationResponse) async {
        await act(NotificationReply(shown, response, host: host))
    }

    /// While the app is open: shown, unless it's about the session on screen.
    nonisolated public func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        let payload = PushPayload(userInfo: notification.request.content.userInfo)
        // Called once, on the main actor.
        nonisolated(unsafe) let done = done
        Task { @MainActor in
            guard case .show(let shown)? = payload else { return done([.banner, .list]) }
            done(isOnScreen(shown.session) ? [] : [.banner, .list, .sound])
        }
    }

    private func isOnScreen(_ session: SessionKey) -> Bool {
        store?.presence.session == session
    }
}
