import Foundation

/// What a Mac does for piton: the choice onboarding and Settings offer.
public enum MacRole: String, Codable, Sendable, CaseIterable {
    /// Runs the daemon: pi, the projects, and the state; this app is its client through the Unix socket.
    case host
    /// Only a client of another host, over the tailnet like the phone.
    case client
}

/// What the Mac app is set up as: a role with what it needs. A Mac nobody has set up yet has none (nil), and that is
/// the only state onboarding is for; once there's one, it's only ever replaced by another.
public enum MacSetup: Sendable, Hashable {
    case host
    case client(HostAddress)

    public var role: MacRole {
        switch self {
        case .host: .host
        case .client: .client
        }
    }

    /// Where the app connects; a host's app reaches its own daemon, `instance`'s.
    public func endpoint(_ instance: Instance = .current) -> Endpoint {
        switch self {
        case .host: instance.endpoint()
        case .client(let address): address.endpoint
        }
    }
}

/// The Mac app's setup in `UserDefaults`. The last host's address stays while the Mac is a host itself, to fill the
/// field when it becomes a client again.
public struct MacSetupDefaults {
    private static let role = "macRole"
    private static let address = "hostAddress"
    private static let port = "hostPort"

    private let defaults: UserDefaults

    public init(_ defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The last host this Mac was a client of.
    public var lastAddress: HostAddress? {
        HostAddress(
            host: defaults.string(forKey: Self.address) ?? "",
            port: defaults.object(forKey: Self.port) as? Int ?? Instance.installed.port)
    }

    /// Nil when this Mac was never set up (or was saved as a client of something that isn't an address).
    public func load() -> MacSetup? {
        switch defaults.string(forKey: Self.role).flatMap(MacRole.init(rawValue:)) {
        case .host: .host
        case .client: lastAddress.map(MacSetup.client)
        case nil: nil
        }
    }

    public func save(_ setup: MacSetup) {
        switch setup {
        case .host: break
        case .client(let address):
            defaults.set(address.host, forKey: Self.address)
            defaults.set(address.port, forKey: Self.port)
        }
        defaults.set(setup.role.rawValue, forKey: Self.role)
    }
}
