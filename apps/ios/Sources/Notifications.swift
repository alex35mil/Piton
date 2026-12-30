import PitonKit
import UIKit

extension DeviceNotifications {
    /// iOS shows the app's scene for a tap by itself.
    static let shared = DeviceNotifications(
        app: App(
            store: { Connection.shared.store },
            connections: { Connection.shared.connections },
            // iOS suspends the app when its user leaves it: only push reaches them.
            showsItself: false,
            registerWithApple: { UIApplication.shared.registerForRemoteNotifications() },
            showWindow: {},
            profile: Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision")))
}

/// What only an app delegate hears: the launch, Apple's token, and pushes that show nothing.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        DeviceNotifications.shared.start()
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        DeviceNotifications.shared.received(token: token)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        DeviceNotifications.shared.gotNoToken(error)
    }

    func application(
        _ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any],
        fetchCompletionHandler done: @escaping (UIBackgroundFetchResult) -> Void
    ) {
        guard let payload = PushPayload(userInfo: userInfo) else { return done(.noData) }
        Task {
            await DeviceNotifications.shared.received(payload)
            done(.newData)
        }
    }
}
