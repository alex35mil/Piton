import Foundation
import Testing

@testable import PitonKit

private func withDefaults(_ body: (UserDefaults) throws -> Void) throws {
    let name = "MacSetupTests-\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: name))
    defer { defaults.removePersistentDomain(forName: name) }
    try body(defaults)
}

@Test func aMacNobodySetUpHasNoSetup() throws {
    try withDefaults { #expect(MacSetupDefaults($0).load() == nil) }
}

@Test func aSetupIsKept() throws {
    try withDefaults { defaults in
        let kept = MacSetupDefaults(defaults)
        let address = try #require(HostAddress(host: "studio.ts.net", port: 7000))
        kept.save(.client(address))
        #expect(kept.load() == .client(address))
        // A host again, it still knows the last host it was a client of.
        kept.save(.host)
        #expect(kept.load() == .host && kept.lastAddress == address)
    }
}

/// An address saved before addresses were checked is no setup, not a client of nowhere.
@Test func aClientOfNoAddressHasNoSetup() throws {
    try withDefaults { defaults in
        defaults.set("client", forKey: "macRole")
        defaults.set("my mac", forKey: "hostAddress")
        #expect(MacSetupDefaults(defaults).load() == nil)
    }
}
