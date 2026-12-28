import SwiftUI

@testable import PitonKit
@testable import PitonUI

/// A screen's view over a store that's connected to its fixture daemon, as the app's is to a real one.
@MainActor
struct OpenedScreen {
    enum Problem: Error, CustomStringConvertible {
        case notConnected
        case undecodable([String])

        var description: String {
            switch self {
            case .notConnected: "the app's store didn't connect to the fixture daemon"
            case .undecodable(let lines): "the app can't read the fixture daemon's \(lines.joined(separator: "; "))"
            }
        }
    }

    let store: Store
    let daemon: FixtureDaemon
    let content: AnyView

    init(_ screen: Screen, _ layout: ScreenLayout) async throws {
        let daemon = FixtureDaemon(screen.data)
        store = Store(
            endpoint: .local(socket: "fixture"), client: "piton-screens", device: layout.device,
            connector: Connector(liveness: Liveness()) { _ in daemon }, unsent: .memory)
        self.daemon = daemon
        store.start()
        do {
            let sessions = screen.data.sessions["sessions"]?.array?.count ?? 0
            let deadline = ContinuousClock.now + .seconds(5)
            while store.daemon == nil || !store.link.isConnected || store.sessions.count != sessions {
                let unread = await daemon.undecodable
                guard unread.isEmpty else { throw Problem.undecodable(unread) }
                guard ContinuousClock.now < deadline else { throw Problem.notConnected }
                try await Task.sleep(for: .milliseconds(5))
            }
            content = try await screen.content(Screen.Stage(store: store, layout: layout))
        } catch {
            store.stop()
            throw error
        }
    }
}
