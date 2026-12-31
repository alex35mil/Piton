import Foundation

// The project's apps a session runs, in its `context` line. Mirrored from the daemon's `project_apps/`.

/// What the user does to a project app (`session.project_app`), by the daemon's words.
public enum ProjectAppAction: String, Sendable, Hashable {
    /// On the daemon's Mac: its address in the browser, or its Mac app.
    case open
    /// Back to its seed.
    case reset
    case stop
}

/// One of a session's project apps: the live ones, and the last one of a name once it's over.
public struct ProjectApp: Decodable, Sendable, Hashable, Identifiable {
    public let name: String
    public let state: ProjectAppState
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
    /// What last became of changed code, for a Mac app Piton keeps up to date.
    public let update: ProjectAppUpdate?

    public var id: String { name }

    /// What the user can do to it now, in the order it's shown. Opening is for an app on the daemon's own Mac: what opens
    /// is there, not on the device that asks.
    public func actions(from endpoint: Endpoint) -> [ProjectAppAction] {
        switch state {
        case .ready:
            let open: [ProjectAppAction] =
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

/// What became of an app's changed code, and when.
public struct ProjectAppUpdate: Decodable, Sendable, Hashable {
    public enum Outcome: Sendable, Hashable {
        /// Hot reloaded: these views show it.
        case reloaded(views: [String])
        /// Built and opened again.
        case relaunched(because: String)
        /// The app already had it.
        case unchanged
        /// It couldn't be built: the app runs on as it was.
        case kept(because: String)
    }

    public let outcome: Outcome
    /// Unix ms.
    public let at: UInt64

    private enum Keys: String, CodingKey { case kind, views, because, at }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        at = try c.decode(UInt64.self, forKey: .at)
        switch try c.decode(String.self, forKey: .kind) {
        case "reloaded": outcome = .reloaded(views: try c.decode([String].self, forKey: .views))
        case "relaunched": outcome = .relaunched(because: try c.decode(String.self, forKey: .because))
        case "unchanged": outcome = .unchanged
        case "kept": outcome = .kept(because: try c.decode(String.self, forKey: .because))
        case let kind: throw UnknownVariant(kind: "project app update", value: kind)
        }
    }
}

/// A command of a project app's definition.
public enum ProjectAppStep: String, Decodable, Sendable, Hashable {
    case prepare, seed, start, reload, reset
}

/// Where a project app is.
public enum ProjectAppState: Decodable, Sendable, Hashable {
    case preparing, seeding, starting, ready, reloading, resetting, stopping, stopped
    case failed(step: ProjectAppStep, reason: String)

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
                step: try c.decode(ProjectAppStep.self, forKey: .step),
                reason: try c.decode(String.self, forKey: .reason))
        case let kind: throw UnknownVariant(kind: "project app state", value: kind)
        }
    }
}
