import Foundation
import Network

/// Where a client reaches a host over the tailnet: a MagicDNS name or an IP address, and a port. One that exists always
/// makes a URL, so what a person typed is checked here, once, and never leaves an app with nowhere to connect.
public struct HostAddress: Sendable, Hashable {
    public let host: String
    public let port: Int
    public let url: URL

    /// Nil when `host` isn't only a name or an address: blank, or with spaces, a scheme, a path, or a port in it.
    public init?(host: String, port: Int) {
        let host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (1...65535).contains(port), let written = Self.written(host),
            let url = URL(string: "ws://\(written):\(port)"), url.host()?.isEmpty == false
        else { return nil }
        self.host = host
        self.port = port
        self.url = url
    }

    /// The host as a URL has it: an IPv6 address in brackets.
    private static func written(_ host: String) -> String? {
        if host.contains(":") {
            return IPv6Address(host) != nil && !host.contains("%") ? "[\(host)]" : nil
        }
        let letters = CharacterSet(charactersIn: "a"..."z").union(CharacterSet(charactersIn: "A"..."Z"))
            .union(CharacterSet(charactersIn: "0"..."9"))
        let allowed = letters.union(CharacterSet(charactersIn: "-._"))
        let scalars = host.unicodeScalars
        return scalars.contains(where: letters.contains) && scalars.allSatisfy(allowed.contains) ? host : nil
    }

    public var endpoint: Endpoint { .remote(url: url) }
}

/// Kept as its host and port alone; reading one checks it as typing it does.
extension HostAddress: Codable {
    private enum CodingKeys: String, CodingKey {
        case host, port
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let host = try c.decode(String.self, forKey: .host)
        guard let address = HostAddress(host: host, port: try c.decode(Int.self, forKey: .port)) else {
            throw DecodingError.dataCorruptedError(forKey: .host, in: c, debugDescription: "not a host address")
        }
        self = address
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(host, forKey: .host)
        try c.encode(port, forKey: .port)
    }
}
