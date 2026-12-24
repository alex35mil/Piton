extension SessionContext.McpServer {
    /// What's wrong with it and what fixes it.
    public struct Problem: Sendable, Hashable {
        /// A few words beside its name.
        public let summary: String
        /// Why, and what happens next.
        public let details: String?
        /// pi's own text, which `details` may say in other words.
        public let error: String?
        public let fix: McpServerAction
    }

    /// None while it works, opens, or is off.
    public var problem: Problem? {
        switch state {
        case .opening, .connected, .dropped, .off: nil
        case .needsSignIn(let details, let byProvider):
            Problem(summary: "needs sign-in", details: details, error: nil, fix: byProvider ? .reconnect : .signIn)
        case .failed(let details, let error):
            Problem(summary: "can't connect", details: details, error: error, fix: .reconnect)
        }
    }
}

extension [SessionContext.McpServer] {
    /// The servers by name under their states, a line per state that has any: `Connected: github, piton`.
    public var byState: String {
        var (connected, opening, failed, signIn, off): ([String], [String], [String], [String], [String]) =
            ([], [], [], [], [])
        for server in self {
            switch server.state {
            case .connected, .dropped: connected.append(server.name)
            case .opening: opening.append(server.name)
            case .failed: failed.append(server.name)
            case .needsSignIn: signIn.append(server.name)
            case .off: off.append(server.name)
            }
        }
        return [
            ("Connected", connected), ("Connecting", opening), ("Can't connect", failed), ("Needs sign-in", signIn),
            ("Off", off),
        ]
        .filter { !$0.1.isEmpty }
        .map { "\($0.0): \($0.1.joined(separator: ", "))" }
        .joined(separator: "\n")
    }
}

/// How many of a session's MCP servers are connected, of those that aren't off.
public struct McpServerCount: Sendable, Hashable {
    public let connected: Int
    public let on: Int
    public let off: Int

    public init(_ servers: [SessionContext.McpServer]) {
        var (connected, on, off) = (0, 0, 0)
        for server in servers {
            switch server.state {
            case .connected, .dropped: (connected, on) = (connected + 1, on + 1)
            case .opening, .needsSignIn, .failed: on += 1
            case .off: off += 1
            }
        }
        (self.connected, self.on, self.off) = (connected, on, off)
    }

    /// For a tag: `3`, or `2/3` while some aren't connected.
    public var short: String { connected == on ? "\(on)" : "\(connected)/\(on)" }

    /// For a row: `3 connected`, `2 of 3 connected`, `2 connected, 1 off`.
    public var long: String {
        let count = connected == on ? "\(on) connected" : "\(connected) of \(on) connected"
        return off == 0 ? count : "\(count), \(off) off"
    }
}
