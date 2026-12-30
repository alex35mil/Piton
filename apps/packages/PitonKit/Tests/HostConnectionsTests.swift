import Foundation
import Testing

@testable import PitonKit

@MainActor private func withDefaults(_ body: @MainActor (UserDefaults) async throws -> Void) async throws {
    let name = "HostConnectionsTests-\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: name))
    defer { defaults.removePersistentDomain(forName: name) }
    try await body(defaults)
}

private func remote(_ host: String, _ port: Int = 7357) throws -> HostRoute {
    .remote(address: try #require(HostAddress(host: host, port: port)))
}

@Test @MainActor func aDeviceNobodySetUpHasNoConnections() async throws {
    try await withDefaults { defaults in
        let connections = HostConnections(defaults)
        #expect(connections.list.isEmpty && connections.current == nil && connections.lastAddress == nil)
    }
}

/// The format on people's devices: changing it needs a migration once Piton has shipped.
@Test @MainActor func theListIsKeptInThisShape() async throws {
    let first = "11111111-1111-1111-1111-111111111111"
    let second = "22222222-2222-2222-2222-222222222222"
    let kept =
        #"[{"host":{"id":"h1","takesNotifications":true},"id":"\#(first)","route":{"thisMac":{}}},"#
        + #"{"id":"\#(second)","route":{"remote":{"address":{"host":"mini.ts.net","port":7000}}}}]"#
    let list = [
        HostConnection(
            id: try #require(UUID(uuidString: first)), route: .thisMac,
            host: ReachedHost(id: "h1", takesNotifications: true)),
        HostConnection(id: try #require(UUID(uuidString: second)), route: try remote("mini.ts.net", 7000), host: nil),
    ]
    let encoder = JSONEncoder()
    encoder.outputFormatting = .sortedKeys
    #expect(String(decoding: try encoder.encode(list), as: UTF8.self) == kept)
    // A Mac that's a host and also a client of another: the apps don't make it yet, but read it.
    try await withDefaults { defaults in
        defaults.set(Data(kept.utf8), forKey: HostConnections.listKey)
        #expect(HostConnections(defaults).list == list)
    }
}

@Test(arguments: [
    "nonsense",
    #"[{"id":"11111111-1111-1111-1111-111111111111","route":{"remote":{"address":{"host":"my mac","port":7357}}}}]"#,
])
@MainActor func whatCantBeReadIsNoConnections(_ kept: String) async throws {
    try await withDefaults { defaults in
        defaults.set(Data(kept.utf8), forKey: HostConnections.listKey)
        #expect(HostConnections(defaults).list.isEmpty)
    }
}

@Test @MainActor func aConnectionIsKept() async throws {
    try await withDefaults { defaults in
        let connections = HostConnections(defaults)
        connections.connect(to: try remote("studio.ts.net", 7000))
        let id = try #require(connections.current?.id)
        connections.setTakesNotifications(true, host: "h1", connection: id)
        #expect(connections.list.count == 1 && HostConnections(defaults).list == connections.list)
        connections.clear()
        #expect(HostConnections(defaults).list.isEmpty)
    }
}

@Test @MainActor func anotherAddressIsTheSameConnection() async throws {
    try await withDefaults { defaults in
        let connections = HostConnections(defaults)
        connections.connect(to: try remote("studio.ts.net"))
        let id = try #require(connections.current?.id)
        connections.setTakesNotifications(true, host: "h1", connection: id)

        connections.connect(to: try remote("studio.ts.net"))
        #expect(connections.current?.host == ReachedHost(id: "h1", takesNotifications: true), "nothing changed")

        let next = try remote("100.64.0.1")
        connections.connect(to: next)
        #expect(connections.list.map(\.id) == [id] && connections.current?.route == next)
        #expect(connections.current?.host == ReachedHost(id: "h1", takesNotifications: false))
    }
}

@Test @MainActor func thisMacAndAnotherHostAreTwoConnections() async throws {
    try await withDefaults { defaults in
        let connections = HostConnections(defaults)
        connections.connect(to: try remote("studio.ts.net", 7000))
        let client = try #require(connections.current?.id)
        connections.reached(host: "h1", connection: client)

        connections.connect(to: .thisMac)
        let host = try #require(connections.current)
        #expect(connections.list.count == 1 && host.id != client && host.host == nil && host.route.role == .host)
        // Its own host now, it still knows the last host it was a client of, after a restart too.
        #expect(HostConnections(defaults).lastAddress == HostAddress(host: "studio.ts.net", port: 7000))

        // What the connection that's gone still hears changes nothing.
        connections.setTakesNotifications(true, host: "h1", connection: client)
        #expect(connections.list == [host])

        connections.connect(to: try remote("studio.ts.net", 7000))
        #expect(connections.current?.id != host.id && connections.current?.route.role == .client)
    }
}

@Test @MainActor func aConnectionRemembersTheHostItReached() async throws {
    try await withDefaults { defaults in
        let connections = HostConnections(defaults)
        connections.connect(to: .thisMac)
        let id = try #require(connections.current?.id)
        connections.reached(host: "h1", connection: id)
        #expect(connections.current?.host == ReachedHost(id: "h1", takesNotifications: false))
        connections.setTakesNotifications(true, host: "h1", connection: id)
        connections.reached(host: "h1", connection: id)
        #expect(connections.current?.host == ReachedHost(id: "h1", takesNotifications: true))
        connections.reached(host: "h2", connection: id)
        #expect(connections.current?.host == ReachedHost(id: "h2", takesNotifications: false))
    }
}

/// The daemon's state as a host with this identity sends it.
private func state(_ host: String) throws -> DaemonState {
    let url = try #require(Bundle.module.url(forResource: "daemon.json", withExtension: nil, subdirectory: "Fixtures"))
    let text = try String(contentsOf: url, encoding: .utf8)
        .replacingOccurrences(of: "0123456789abcdef0123456789abcdef", with: host)
    guard case .daemon(let state) = try JSONDecoder().decode(Incoming.self, from: Data(text.utf8)) else {
        throw CocoaError(.coderInvalidValue)
    }
    return state
}

@Test @MainActor func onlyTheFollowedStoreSaysWhichHostWasReached() async throws {
    func store(_ route: HostRoute) -> Store {
        Store(endpoint: route.endpoint(), client: "test", device: .iphone, unsent: .memory)
    }
    try await withDefaults { defaults in
        let connections = HostConnections(defaults)
        connections.connect(to: try remote("studio.ts.net"))
        let id = try #require(connections.current?.id)
        let old = store(try remote("studio.ts.net"))
        connections.follow(old, connection: id)
        old.daemon = try state("h1")
        try await until { connections.current?.host?.id == "h1" }

        connections.connect(to: try remote("mini.ts.net"))
        let new = store(try remote("mini.ts.net"))
        connections.follow(new, connection: id)
        old.daemon = try state("h3")
        try await Task.sleep(for: .milliseconds(50))
        #expect(connections.current?.host?.id == "h1", "the store left says nothing")
        new.daemon = try state("h2")
        try await until { connections.current?.host?.id == "h2" }
    }
}
