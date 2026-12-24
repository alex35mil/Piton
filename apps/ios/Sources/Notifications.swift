import PitonKit
import UIKit
import UserNotifications

/// Notifications on this device: permission, registering with Apple and the host, what a tap or a reply does, and taking
/// back what the user dealt with elsewhere. What's sent and its text are the host's (`cli/src/notifications/`).
@MainActor
final class Notifications: NSObject {
    static let shared = Notifications()

    private let center = UNUserNotificationCenter.current()
    private let defaults = UserDefaults.standard
    /// The store registered with, and its host's identity.
    private weak var store: Store?
    /// Apple's token, once it gave one.
    private var token: Data?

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
        get { defaults.string(forKey: "notificationsHost") }
        set { defaults.set(newValue, forKey: "notificationsHost") }
    }

    /// At launch, before any notification is handled: what each kind offers. Every action needs the device unlocked: a
    /// reply can approve a merge.
    func start() {
        center.delegate = self
        func text(_ button: String) -> UNTextInputNotificationAction {
            UNTextInputNotificationAction(
                identifier: "text", title: button, options: [.authenticationRequired], textInputButtonTitle: "Send",
                textInputPlaceholder: "")
        }
        func choice(_ id: String, _ title: String) -> UNNotificationAction {
            UNNotificationAction(identifier: id, title: title, options: [.authenticationRequired])
        }
        func category(_ id: String, _ actions: [UNNotificationAction]) -> UNNotificationCategory {
            UNNotificationCategory(identifier: id, actions: actions, intentIdentifiers: [])
        }
        center.setNotificationCategories([
            category("reply", [text("Reply")]),
            category("answer", [text("Answer")]),
            category("confirm", [choice("yes", "Yes"), choice("no", "No")]),
            category("open", []),
        ])
    }

    /// `store` reached its host. With notifications turned on there, iOS asks the user once whether this device may show
    /// them, then it registers. Again whenever they're turned on and whenever the app comes back, since the user may have
    /// changed their mind in iOS's settings.
    func connected(_ store: Store, host: String, notifications: Bool) async {
        self.store = store
        guard notifications else { return }
        let allowed = (try? await center.requestAuthorization(options: [.alert, .sound])) ?? false
        guard self.store === store else { return }
        guard allowed else {
            self.host = nil
            await store.dropNotifications(device: device)
            return
        }
        self.host = host
        UIApplication.shared.registerForRemoteNotifications()
        register()
    }

    /// The app connects to another host from now on: `store`'s sends no more here.
    func left(_ store: Store) async {
        host = nil
        await store.dropNotifications(device: device)
    }

    func received(token: Data) {
        self.token = token
        register()
    }

    private func register() {
        guard let token, let host, let topic = Bundle.main.bundleIdentifier else { return }
        #if targetEnvironment(simulator)
            let environment = PushEnvironment.development
        #else
            let profile = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision")
            let environment = PushEnvironment(provisioningProfile: profile.flatMap { try? Data(contentsOf: $0) })
        #endif
        store?.takeNotifications(
            .init(device: device, address: PushAddress(token: token, topic: topic, environment: environment)) { open in
                Task { await self.remove { $0.host == host && !open.contains($0.session) } }
            })
    }

    /// The user looks at `session` here: its notifications go.
    func looking(at session: SessionKey) async {
        await remove { $0.session == session }
    }

    /// A push that shows nothing: the user dealt with a session elsewhere.
    func received(_ payload: PushPayload) async {
        switch payload {
        case .handled(let host, let session, let at):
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
        let store = Connection.shared.store
        store?.start()
        switch reply {
        case .open(let session):
            store?.requested = session
        case .send(let session, let text):
            guard let store else { return }
            switch await store.reply(to: session, text: text, within: Self.replyLimit) {
            case .delivered: break
            case .refused(let reason): say("Reply not sent", reason)
            case .waiting: say(waiting: Instance.current)
            }
        case .answer(let session, let dialog, let answer):
            guard let store else { return }
            switch await store.reply(to: session, dialog: dialog, answer, within: Self.replyLimit) {
            case .delivered: break
            case .refused(let reason): say("Answer not sent", reason)
            case .waiting: say("Answer not sent", "Your Mac can't be reached. Open Piton to answer.")
            }
        case .otherHost:
            say("Not sent", "This notification is from a Mac Piton no longer connects to.")
        case .nothing: break
        }
        // iOS suspends the app right after: what the host hasn't confirmed is on the device first.
        await store?.flushUnsent()
    }

    private func say(waiting instance: Instance) {
        switch instance {
        case .installed: say("Reply waiting", "Your Mac can't be reached. It goes when you open Piton.")
        // Piton Dev keeps nothing on a device (`Instance.unsent`).
        case .dev: say("Reply not sent", "Your Mac can't be reached. Open Piton Dev and send it again.")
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
extension Notifications: UNUserNotificationCenterDelegate {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler done: @escaping () -> Void
    ) {
        let shown = PushPayload(userInfo: response.notification.request.content.userInfo)
        let chosen: NotificationResponse? =
            switch response.actionIdentifier {
            case UNNotificationDefaultActionIdentifier: .tapped
            case "text": .text((response as? UNTextInputNotificationResponse)?.userText ?? "")
            case "yes": .yes
            case "no": .no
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
    nonisolated func userNotificationCenter(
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

/// What only an app delegate hears: the launch, Apple's token, and pushes that show nothing.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        Notifications.shared.start()
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        Notifications.shared.received(token: token)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        AppLogging.shared.record(
            "notifications.no_token error=\(error.localizedDescription)", category: "notifications", detail: .info)
    }

    func application(
        _ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any],
        fetchCompletionHandler done: @escaping (UIBackgroundFetchResult) -> Void
    ) {
        guard let payload = PushPayload(userInfo: userInfo) else { return done(.noData) }
        Task {
            await Notifications.shared.received(payload)
            done(.newData)
        }
    }
}
