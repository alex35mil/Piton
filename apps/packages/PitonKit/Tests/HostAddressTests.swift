import Foundation
import Testing

@testable import PitonKit

@Test func aHostAddressIsANameOrAnIPAddress() {
    func url(_ host: String, _ port: Int = 7357) -> String? { HostAddress(host: host, port: port)?.url.absoluteString }
    #expect(url("my-mac.example.ts.net") == "ws://my-mac.example.ts.net:7357")
    #expect(url(" my_mac ") == "ws://my_mac:7357")
    #expect(url("100.64.0.1", 7000) == "ws://100.64.0.1:7000")
    #expect(url("fd7a:115c:a1e0::1") == "ws://[fd7a:115c:a1e0::1]:7357")
}

@Test(arguments: ["", "  ", "my mac", "mac:7357", "ws://mac", "mac/", "user@mac", "...", "mac?x", "fe80::1%en0"])
func anythingElseIsNoHostAddress(_ host: String) {
    #expect(HostAddress(host: host, port: 7357) == nil)
}

@Test func aHostAddressNeedsARealPort() {
    #expect(HostAddress(host: "mac", port: 0) == nil && HostAddress(host: "mac", port: 65536) == nil)
}
