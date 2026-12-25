import Foundation

/// Whether the user is looking at a session here: the one the app shows, while the app is in use. The host holds what
/// happens in it, and tells the user's devices only when they turn out not to have been there.
public struct Presence: Sendable, Equatable {
    /// Whether the app is in front with its user there.
    public enum Use: Sendable, Equatable {
        case active
        /// Not since their last input here.
        case away(since: Date)
    }

    /// Where the user is, as the host hears it.
    public enum User: Sendable, Hashable {
        case at(SessionKey)
        /// At no session here, their last input at `input`.
        case left(input: Date)

        /// `idle_ms` counts to now: clocks differ between devices.
        var json: JSON {
            switch self {
            case .at(let session): .object(["at": .integer(Int64(session))])
            case .left(let input):
                .object(["left": .object(["idle_ms": .integer(Int64(max(0, -input.timeIntervalSinceNow) * 1000))])])
            }
        }
    }

    /// The session on screen, in any state.
    public var shows: SessionKey?
    public var use: Use

    public init(shows: SessionKey? = nil, use: Use = .away(since: .distantPast)) {
        self.shows = shows
        self.use = use
    }

    /// The session the user is looking at.
    public var session: SessionKey? {
        switch use {
        case .active: shows
        case .away: nil
        }
    }

    public var user: User {
        switch (use, shows) {
        case (.active, let session?): .at(session)
        // They closed it, or went to another screen.
        case (.active, nil): .left(input: .now)
        case (.away(let since), _): .left(input: since)
        }
    }

    /// How long a Mac without keyboard or mouse input still counts as in use: a phone locks itself, a Mac's window
    /// stays in front when its user walks away. The host holds a notification a little longer (`held.rs`).
    public static let idleLimit: TimeInterval = 120
}
