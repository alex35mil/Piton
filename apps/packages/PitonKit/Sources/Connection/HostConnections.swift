import Foundation
import Observation

/// A host the app connects to.
public struct HostConnection: Codable, Hashable, Sendable, Identifiable {
    /// The connection's own: it exists before it reaches a host, and its address can change.
    public let id: UUID
    public internal(set) var route: HostRoute
    /// The host this connection last reached; nil until it reached one.
    public internal(set) var host: ReachedHost?
}

/// How the app reaches a host.
public enum HostRoute: Codable, Hashable, Sendable {
    /// This Mac's own daemon, over its socket. Only the Mac app creates it.
    case thisMac
    case remote(address: HostAddress)

    /// Where a store connects; this Mac's daemon is `instance`'s.
    public func endpoint(_ instance: Instance = .current) -> Endpoint {
        switch self {
        case .thisMac: instance.endpoint()
        case .remote(let address): address.endpoint
        }
    }
}

/// A host as a connection knows it, whatever its address is.
public struct ReachedHost: Codable, Hashable, Sendable {
    /// The host's identity (`DaemonState.hostID`).
    public let id: String
    /// Whether this device takes this host's notifications: pushed, or shown by the Mac app itself.
    public internal(set) var takesNotifications: Bool
}

/// The hosts this app connects to, kept in `UserDefaults` as one list, in the same shape on every device. The apps use
/// one connection for now: that limit is `connect(to:)`'s, not the list's. "Client storage" in docs/design.md.
@MainActor
@Observable
public final class HostConnections {
    static let listKey = "hostConnections"
    static let lastAddressKey = "lastHostAddress"

    public private(set) var list: [HostConnection]
    /// The last remote address used, kept while a Mac is its own host: it fills the field when that Mac becomes a client
    /// again. Not a connection.
    public private(set) var lastAddress: HostAddress?
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var following: Task<Void, Never>?

    public init(_ defaults: UserDefaults = .standard) {
        self.defaults = defaults
        list = Self.read([HostConnection].self, Self.listKey, from: defaults) ?? []
        lastAddress = Self.read(HostAddress.self, Self.lastAddressKey, from: defaults)
    }

    /// The connection the app uses; nil until there's one.
    public var current: HostConnection? { list.first }

    /// Makes `route` the one connection. Another address is still the same connection, and its host is remembered until
    /// the address reaches another one; it takes notifications again once it's reached. Between this Mac and a remote
    /// host, it's a new connection.
    public func connect(to route: HostRoute) {
        guard current?.route != route else { return }
        var next = HostConnection(id: UUID(), route: route, host: nil)
        switch (current?.route, route) {
        case (.remote, .remote):
            if let current {
                next = current
                next.route = route
                next.host?.takesNotifications = false
            }
        case (.thisMac, .remote), (.remote, .thisMac), (.thisMac, .thisMac), (nil, .thisMac), (nil, .remote): break
        }
        list = [next]
        save(list, Self.listKey)
        switch route {
        case .thisMac: break
        case .remote(let address):
            lastAddress = address
            save(address, Self.lastAddressKey)
        }
    }

    /// No connections, as on a device that was never set up.
    public func clear() {
        following?.cancel()
        list = []
        save(list, Self.listKey)
    }

    /// Remembers each host `store` reaches as `connection`'s, until another store is followed.
    public func follow(_ store: Store, connection: HostConnection.ID) {
        following?.cancel()
        following = Task { [weak self, weak store] in
            for await host in Observations({ store?.daemon?.hostID }) {
                guard !Task.isCancelled, let self else { return }
                if let host { self.reached(host: host, connection: connection) }
            }
        }
    }

    /// `connection` reached `host`. Another host than the one remembered takes its place, with no notifications taken yet.
    func reached(host: String, connection: HostConnection.ID) {
        change(connection) { connection in
            if connection.host?.id != host { connection.host = ReachedHost(id: host, takesNotifications: false) }
        }
    }

    /// Whether this device takes the notifications of `host`, which `connection` reached. The host is remembered here too:
    /// notifications may hear of it first.
    func setTakesNotifications(_ takes: Bool, host: String, connection: HostConnection.ID) {
        change(connection) { $0.host = ReachedHost(id: host, takesNotifications: takes) }
    }

    /// Changes one connection, and saves only a real change. One that's gone stays gone.
    private func change(_ id: HostConnection.ID, _ body: (inout HostConnection) -> Void) {
        guard let index = list.firstIndex(where: { $0.id == id }) else { return }
        var connection = list[index]
        body(&connection)
        guard connection != list[index] else { return }
        list[index] = connection
        save(list, Self.listKey)
    }

    private func save(_ value: some Encodable, _ key: String) {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        // Strings, numbers, and flags: they always encode.
        guard let data = try? encoder.encode(value) else { return }
        defaults.set(data, forKey: key)
    }

    /// Nil when nothing is kept, or when it can't be read: the app is then set up again.
    private static func read<Value: Decodable>(_ type: Value.Type, _ key: String, from defaults: UserDefaults) -> Value?
    {
        guard let data = defaults.data(forKey: key) else { return nil }
        do {
            return try JSONDecoder().decode(type, from: data)
        } catch {
            AppLogging.shared.record("connections.unreadable key=\(key) error=\(error)", detail: .info)
            return nil
        }
    }
}
