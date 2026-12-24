import Foundation

/// Whether the user is looking at a session here: the one the app shows, while the app is in use. The host sends no
/// notification for it.
public struct Presence: Sendable, Equatable {
    /// The session on screen, in any state.
    public var shows: SessionKey?
    /// The app is in front and its user is there.
    public var inUse: Bool

    public init(shows: SessionKey? = nil, inUse: Bool = false) {
        self.shows = shows
        self.inUse = inUse
    }

    /// The session the user is looking at.
    public var session: SessionKey? { inUse ? shows : nil }

    /// How long a Mac without keyboard or mouse input still counts as in use: a phone locks itself, a Mac's window
    /// stays in front when its user walks away.
    public static let idleLimit: TimeInterval = 120
}
