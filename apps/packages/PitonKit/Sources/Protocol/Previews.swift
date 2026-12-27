import Foundation

// Previews: what a session's agent showed the user, for the Review Panel.
// Mirrored from the daemon: see `Protocol.swift`.

public typealias PreviewID = UInt64

/// Something the agent showed: a title, and its revisions, oldest first and never empty.
public struct Preview: Codable, Sendable, Hashable, Identifiable {
    public let id: PreviewID
    public let title: String
    /// The newest revision the user opened, on any device; 0 for none.
    public let seen: Int
    public let revisions: [PreviewRevision]

    public init(id: PreviewID, title: String, seen: Int, revisions: [PreviewRevision]) {
        self.id = id
        self.title = title
        self.seen = seen
        self.revisions = revisions
    }
}

public struct PreviewRevision: Codable, Sendable, Hashable {
    /// From 1.
    public let number: Int
    /// When it was shown, Unix ms.
    public let at: Int64
    public let variants: [PreviewVariant]

    public init(number: Int, at: Int64, variants: [PreviewVariant]) {
        self.number = number
        self.at = at
        self.variants = variants
    }
}

public struct PreviewVariant: Codable, Sendable, Hashable {
    public let name: String
    public let content: PreviewContent

    public init(name: String, content: PreviewContent) {
        self.name = name
        self.content = content
    }
}

/// What a variant shows.
public enum PreviewContent: Sendable, Hashable {
    /// A self-contained HTML page, fetched on its own (`preview.page`).
    case page
}

extension PreviewContent: Codable {
    private enum CodingKeys: String, CodingKey { case kind }
    private enum Kind: String, Codable { case page }

    public init(from decoder: Decoder) throws {
        switch try decoder.container(keyedBy: CodingKeys.self).decode(Kind.self, forKey: .kind) {
        case .page: self = .page
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .page: try c.encode(Kind.page, forKey: .kind)
        }
    }
}

/// A revision by its preview.
public struct PreviewRevisionRef: Codable, Sendable, Hashable {
    public let preview: PreviewID
    public let revision: Int

    public init(preview: PreviewID, revision: Int) {
        self.preview = preview
        self.revision = revision
    }
}

/// What the session list says of a session's previews.
public struct PreviewsMark: Codable, Sendable, Hashable {
    /// The revision shown last.
    public let newest: PreviewRevisionRef
    /// Some preview's newest revision wasn't opened on any device yet.
    public let unseen: Bool

    public init(newest: PreviewRevisionRef, unseen: Bool) {
        self.newest = newest
        self.unseen = unseen
    }
}

/// One variant's page, by its place in its revision.
public struct PreviewPageRef: Sendable, Hashable {
    public let revision: PreviewRevisionRef
    public let variant: Int

    public init(revision: PreviewRevisionRef, variant: Int) {
        self.revision = revision
        self.variant = variant
    }
}

/// `previews.list`'s answer.
struct PreviewList: Decodable {
    let previews: [Preview]
}

/// `preview.page`'s answer: the page's HTML, UTF-8.
struct PreviewPage: Decodable {
    let data: Data
}
