import PitonKit

/// The connections Piton starts with, and the host setup it checks: this Mac's own. Piton Dev is built with a file of its
/// own in this one's place (`apps/macos/Dev/`).
@MainActor
enum SetupSource {
    /// None until this Mac is first set up.
    static func connections() -> HostConnections { HostConnections() }

    static func hostSetup() -> HostSetup { HostSetup(runner: SetupRunner()) }
}
