import Foundation
import PitonKit

/// Piton Dev's: only that app is built with this folder, never Piton (whose own is `apps/macos/Installed/`). Every start
/// is the dev daemon's app again, whatever the role was changed to, or, with `mise run dev --onboarding`, a Mac that was
/// never set up. The host setup it checks and fixes is the dev instance's, inside its folder, never this Mac's own.
@MainActor
enum SetupSource {
    static func connections() -> HostConnections {
        let connections = HostConnections()
        if CommandLine.arguments.contains("--onboarding") {
            connections.clear()
        } else {
            connections.connect(to: .thisMac)
        }
        return connections
    }

    static func hostSetup() -> HostSetup {
        let root = Instance.devRoot()
        let piton = PitonBinary.installed(root.appending(path: "bin/piton"))
        return HostSetup(
            runner: SetupRunner(
                find: { piton },
                options: [
                    "--config-home", root.appending(path: "config").path,
                    "--link", root.appending(path: "link/piton").path,
                ],
                startCommand: "mise run dev"))
    }
}
