/// What a Mac does for piton: the choice onboarding and Settings offer while the app has one connection. Never kept: it's
/// that connection's route.
public enum MacRole: Sendable, Hashable, CaseIterable {
    /// Runs the daemon: pi, the projects, and the state; this app is its client through the Unix socket.
    case host
    /// Only a client of another host, over the tailnet like the phone.
    case client
}

extension HostRoute {
    /// The role of a Mac whose one connection goes this way.
    public var role: MacRole {
        switch self {
        case .thisMac: .host
        case .remote: .client
        }
    }
}
