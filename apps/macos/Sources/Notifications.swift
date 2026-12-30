import AppKit
import PitonKit

extension DeviceNotifications {
    static let shared = DeviceNotifications(
        app: App(
            store: { AppDelegate.connection?.store },
            connections: { AppDelegate.connection?.connections },
            showsItself: true,
            registerWithApple: { NSApp.registerForRemoteNotifications() },
            // Opening the app again shows a window when none is open, as a click in the Dock does.
            showWindow: { NSWorkspace.shared.open(Bundle.main.bundleURL) },
            profile: Bundle.main.bundleURL.appending(path: "Contents/embedded.provisionprofile")))
}

/// What only an app delegate hears: the launch, Apple's token, pushes that show nothing, and quitting.
final class AppDelegate: NSObject, NSApplicationDelegate {
    @MainActor static var connection: Connection?

    func applicationWillFinishLaunching(_ notification: Notification) {
        DeviceNotifications.shared.start()
    }

    func application(_ application: NSApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        DeviceNotifications.shared.received(token: token)
    }

    func application(_ application: NSApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        DeviceNotifications.shared.gotNoToken(error)
    }

    func application(_ application: NSApplication, didReceiveRemoteNotification userInfo: [String: Any]) {
        guard let payload = PushPayload(userInfo: userInfo) else { return }
        Task { await DeviceNotifications.shared.received(payload) }
    }

    /// Quitting waits until what the host hasn't confirmed is on the device, and until the host heard the user left: a quit
    /// handler can't wait for a write, so the app says it'll quit later and does once both are done.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let connection = Self.connection, let store = connection.store else { return .terminateNow }
        connection.leave()
        Task {
            await store.flushUnsent()
            await store.flushPresence(within: .seconds(1))
            sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}
