import Foundation

// Previews: what a session's agent showed the user, for the Review Panel, and the user's comments on it.
// Mirrored from the daemon: see `Protocol.swift`.

public typealias PreviewID = UInt64

/// Something the agent showed: a title, and its revisions, oldest first and never empty.
public struct Preview: Codable, Sendable, Hashable, Identifiable {
    public let id: PreviewID
    public let title: String
    /// The newest revision the user opened, on any device; 0 for none.
    public let seen: Int
    public let revisions: [PreviewRevision]
    /// The user's, by number.
    public let comments: [PreviewComment]

    public init(
        id: PreviewID, title: String, seen: Int, revisions: [PreviewRevision], comments: [PreviewComment] = []
    ) {
        self.id = id
        self.title = title
        self.seen = seen
        self.revisions = revisions
        self.comments = comments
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
    /// How often the comments on them changed: another count, and they're read again.
    public let changes: Int

    public init(newest: PreviewRevisionRef, unseen: Bool, changes: Int = 0) {
        self.newest = newest
        self.unseen = unseen
        self.changes = changes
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

/// A comment on a part of one variant, by its number in its preview, which never changes.
public struct PreviewComment: Codable, Sendable, Hashable, Identifiable {
    public enum State: Sendable, Hashable {
        /// Only the user has it: it can be edited, deleted, and sent.
        case draft
        /// The agent has it, or it waits in the session's queue. When, Unix ms.
        case sent(at: Int64)
        /// The agent said what it did about it, showing `revision`.
        case answered(at: Int64, revision: Int, text: String)
    }

    public let number: Int
    public let revision: Int
    /// The variant's place in the revision.
    public let variant: Int
    public let size: CommentedSize
    public let target: Target
    public let text: String
    /// When it was made, Unix ms.
    public let at: Int64
    public let state: State

    public var id: Int { number }

    public init(
        number: Int, revision: Int, variant: Int, size: CommentedSize, target: Target, text: String, at: Int64,
        state: State
    ) {
        self.number = number
        self.revision = revision
        self.variant = variant
        self.size = size
        self.target = target
        self.text = text
        self.at = at
        self.state = state
    }
}

extension PreviewComment.State: Codable {
    private enum CodingKeys: String, CodingKey { case kind, at, revision, text }
    private enum Kind: String, Codable { case draft, sent, answered }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(Kind.self, forKey: .kind) {
        case .draft: self = .draft
        case .sent: self = .sent(at: try c.decode(Int64.self, forKey: .at))
        case .answered:
            self = .answered(
                at: try c.decode(Int64.self, forKey: .at), revision: try c.decode(Int.self, forKey: .revision),
                text: try c.decode(String.self, forKey: .text))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .draft: try c.encode(Kind.draft, forKey: .kind)
        case .sent(let at):
            try c.encode(Kind.sent, forKey: .kind)
            try c.encode(at, forKey: .at)
        case .answered(let at, let revision, let text):
            try c.encode(Kind.answered, forKey: .kind)
            try c.encode(at, forKey: .at)
            try c.encode(revision, forKey: .revision)
            try c.encode(text, forKey: .text)
        }
    }
}

/// The size a comment was made at, and what the page was laid out at then, in CSS pixels.
public struct CommentedSize: Codable, Sendable, Hashable {
    public let name: PreviewSize
    public let width: Double
    public let height: Double

    public init(name: PreviewSize, width: Double, height: Double) {
        self.name = name
        self.width = width
        self.height = height
    }
}

extension CommentedSize {
    /// It as a request carries it.
    var json: JSON {
        .object(["name": .string(name.rawValue), "width": .number(width), "height": .number(height)])
    }
}

/// A comment by its preview.
public struct PreviewCommentRef: Sendable, Hashable {
    public let preview: PreviewID
    public let number: Int

    public init(preview: PreviewID, number: Int) {
        self.preview = preview
        self.number = number
    }
}

/// A comment as it's made. `key` is this app's own id for it: one sent twice is one comment.
public struct NewPreviewComment: Sendable, Hashable {
    public let on: PreviewPageRef
    public let key: String
    public let size: CommentedSize
    public let target: Target
    public let text: String
    /// The part it's about, a PNG.
    public let picture: Data

    public init(
        on: PreviewPageRef, key: String, size: CommentedSize, target: Target, text: String, picture: Data
    ) {
        self.on = on
        self.key = key
        self.size = size
        self.target = target
        self.text = text
        self.picture = picture
    }
}

/// `comment.add`'s answer.
struct AddedComment: Decodable {
    let number: Int
}

/// `previews.list`'s answer.
struct PreviewList: Decodable {
    let previews: [Preview]
}

/// `preview.page`'s answer: the page's HTML, UTF-8.
struct PreviewPage: Decodable {
    let data: Data
}
