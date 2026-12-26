import Foundation

// The user's flags on sessions and chats: a mark to come back to one, with a note saying why. The agent never sees them.
// Mirrored from the daemon: see `Protocol.swift`.

/// A session's flag, its kind's name and color as they are now.
public struct SessionFlag: Codable, Sendable, Hashable {
    /// Its kind's key (`SessionFlagKind.key`).
    public let kind: String
    public let name: String
    public let color: FlagColor
    /// What it's for, on one line; nil without one.
    public let note: String?

    public init(kind: String, name: String, color: FlagColor, note: String? = nil) {
        self.kind = kind
        self.name = name
        self.color = color
        self.note = note
    }

    /// What it reads as: `On Hold: waiting for the review`, the name alone without a note, and for Piton's own Flagged
    /// the note alone, since the symbol says the rest.
    public var text: String {
        switch note {
        case nil: name
        case .some(let note): kind == SessionFlagKind.flagged ? note : "\(name): \(note)"
        }
    }
}

/// A kind of flag a session can have: Piton's Flagged, or one of the user's (`[sessions.flags]` in the host file).
public struct SessionFlagKind: Codable, Sendable, Hashable, Identifiable {
    /// Piton's own kind's key.
    public static let flagged = "flagged"

    /// What sessions and shortcuts name it by: it stays when the flag is renamed.
    public let key: String
    public let name: String
    public let color: FlagColor

    public var id: String { key }

    public init(key: String, name: String, color: FlagColor) {
        self.key = key
        self.name = name
        self.color = color
    }
}

/// A flag's color, from the theme's set (`flag.<name>.color`).
public enum FlagColor: String, Codable, Sendable, Hashable, CaseIterable {
    case red, orange, yellow, green, blue, purple, gray

    /// The theme token it's drawn with.
    public var token: String { "flag.\(rawValue).color" }
}
