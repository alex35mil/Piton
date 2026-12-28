import Foundation

// The project's apps a session runs, in its `context` line. Mirrored from the daemon's `app_runs/`.

/// What the user does to an app run (`session.app_run`), by the daemon's words.
public enum AppRunAction: String, Sendable, Hashable {
    /// On the daemon's Mac: its address in the browser, or its Mac app.
    case open
    /// Back to its seed.
    case reset
    case stop
}

/// One of a session's app runs: the live ones, and the last one of a name once it's over.
public struct AppRun: Decodable, Sendable, Hashable, Identifiable {
    public let name: String
    public let state: AppRunState
    /// When it got to its state (Unix ms).
    public let since: UInt64
    /// On the host, outside the sandbox.
    public let host: Bool
    /// Its address on the daemon's Mac.
    public let address: String?
    /// Whether it has something to open there.
    public let opens: Bool
    /// The last lines a failed one printed.
    public let output: String?

    public var id: String { name }

    /// What the user can do to it now, in the order it's shown. Opening is for an app on the daemon's own Mac: what opens
    /// is there, not on the device that asks.
    public func actions(from endpoint: Endpoint) -> [AppRunAction] {
        switch state {
        case .ready:
            let open: [AppRunAction] =
                switch endpoint {
                case .local: opens ? [.open] : []
                case .remote: []
                }
            return open + [.reset, .stop]
        case .preparing, .seeding, .starting, .reloading, .resetting: return [.stop]
        case .stopping, .stopped, .failed: return []
        }
    }
}

/// A command of an app run's definition.
public enum AppRunStep: String, Decodable, Sendable, Hashable {
    case prepare, seed, start, reload, reset
}

/// Where an app run is.
public enum AppRunState: Decodable, Sendable, Hashable {
    case preparing, seeding, starting, ready, reloading, resetting, stopping, stopped
    case failed(step: AppRunStep, reason: String)

    private enum Keys: String, CodingKey { case kind, step, reason }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "preparing": self = .preparing
        case "seeding": self = .seeding
        case "starting": self = .starting
        case "ready": self = .ready
        case "reloading": self = .reloading
        case "resetting": self = .resetting
        case "stopping": self = .stopping
        case "stopped": self = .stopped
        case "failed":
            self = .failed(
                step: try c.decode(AppRunStep.self, forKey: .step), reason: try c.decode(String.self, forKey: .reason))
        case let kind: throw UnknownVariant(kind: "app run state", value: kind)
        }
    }
}
