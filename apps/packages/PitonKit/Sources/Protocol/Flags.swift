import Foundation

// The user's flags on sessions and chats: a mark to come back to one, with a note saying why. The agent never sees them.
// Mirrored from the daemon: see `Protocol.swift`.

/// A session's flag, its kind as it is now.
public struct SessionFlag: Codable, Sendable, Hashable {
    /// Its kind's key (`SessionFlagKind.key`), which it keeps when the kind is gone.
    public let key: String
    /// Nil once the user removed it from their flags.
    public let kind: SessionFlagKind?
    /// What it's for, in one line or a few; nil without one.
    public let note: String?

    public init(key: String, kind: SessionFlagKind?, note: String? = nil) {
        self.key = key
        self.kind = kind
        self.note = note
    }

    private enum CodingKeys: String, CodingKey { case key, kind, note }

    /// A kind inside its flag, whose key is the flag's.
    private struct Look: Codable {
        let name: String
        let short: String?
        let color: FlagColor
        let priority: FlagPriority
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let key = try c.decode(String.self, forKey: .key)
        self.key = key
        kind = try c.decodeIfPresent(Look.self, forKey: .kind).map {
            SessionFlagKind(key: key, name: $0.name, short: $0.short, color: $0.color, priority: $0.priority)
        }
        note = try c.decodeIfPresent(String.self, forKey: .note)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(key, forKey: .key)
        try c.encodeIfPresent(
            kind.map { Look(name: $0.name, short: $0.short, color: $0.color, priority: $0.priority) }, forKey: .kind)
        try c.encodeIfPresent(note, forKey: .note)
    }

    /// Its full name.
    public var name: String { kind?.name ?? "Removed Flag" }

    /// The note's first line: what a list has room for.
    public var summary: String? { note?.split(separator: "\n").first.map(String.init) }

    /// All of it: `On Hold: waiting for the review`, or the name alone without a note.
    public var text: String { note.map { "\(name): \($0)" } ?? name }
}

/// A kind of flag a session can have: a default one, or the user's (`[sessions.flags]` in the host file).
public struct SessionFlagKind: Codable, Sendable, Hashable, Identifiable {
    /// What sessions and shortcuts name it by: it stays when the flag is renamed.
    public let key: String
    public let name: String
    /// What lists call it, when the user gave it a shorter name.
    public let short: String?
    public let color: FlagColor
    public let priority: FlagPriority

    public var id: String { key }

    public init(key: String, name: String, short: String? = nil, color: FlagColor, priority: FlagPriority = .normal) {
        self.key = key
        self.name = name
        self.short = short
        self.color = color
        self.priority = priority
    }

    /// Its name in a list.
    public var label: String { short ?? name }
}

/// Where Switch Session lists the sessions with a flag, after the unread ones: before every other one, where they'd be
/// without it, or after every other one.
public enum FlagPriority: String, Codable, Sendable, Hashable, CaseIterable {
    case high, normal, low
}

/// A flag's color, from the theme's set (`flag.<name>.color`).
public enum FlagColor: String, Codable, Sendable, Hashable, CaseIterable {
    case red, orange, yellow, green, blue, purple, gray

    /// The theme token it's drawn with.
    public var token: String { "flag.\(rawValue).color" }
}
