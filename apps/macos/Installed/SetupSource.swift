import PitonKit

/// What Piton starts set up as, and the host setup it checks: this Mac's own. Piton Dev is built with a file of its own
/// in this one's place (`apps/macos/Dev/`).
@MainActor
enum SetupSource {
    /// Nil until this Mac is first set up.
    static func load() -> MacSetup? { MacSetupDefaults().load() }

    static func hostSetup() -> HostSetup { HostSetup(runner: SetupRunner()) }
}
