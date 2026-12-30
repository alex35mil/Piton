import Foundation

// A session's checkout, browsed: `files.list`, `session.file`, `session.changes`, and `session.change_diff` replies.
// Mirrored from the daemon: see `Protocol.swift` (`cli/src/project/files.rs`, `cli/src/project/changes.rs`).

/// What `files.list` replies: the files of the checkout a prompt box's session has or will have.
public enum FileListing: Decodable, Sendable, Hashable {
    case files(CheckoutFiles)
    /// Its folder isn't in a Git checkout.
    case noCheckout

    private enum CodingKeys: String, CodingKey { case kind }

    public init(from decoder: Decoder) throws {
        switch try decoder.container(keyedBy: CodingKeys.self).decode(String.self, forKey: .kind) {
        case "files": self = .files(try CheckoutFiles(from: decoder))
        case "no_checkout": self = .noCheckout
        case let kind: throw UnknownVariant(kind: "file listing", value: kind)
        }
    }
}

/// A checkout's files, by their paths from its top folder: tracked and untracked, never ignored.
public struct CheckoutFiles: Decodable, Sendable, Hashable {
    public let root: String
    public let files: [String]
    /// There were more than the core lists.
    public let truncated: Bool

    public init(root: String, files: [String], truncated: Bool = false) {
        self.root = root
        self.files = files
        self.truncated = truncated
    }
}

/// A checkout's uncommitted changes. A file changed in both is in both.
public struct CheckoutChanges: Decodable, Sendable, Hashable {
    public let root: String
    public let unstaged: [ChangedFile]
    public let staged: [ChangedFile]
    /// There were more than the core lists.
    public let truncated: Bool

    public init(root: String, unstaged: [ChangedFile], staged: [ChangedFile], truncated: Bool = false) {
        self.root = root
        self.unstaged = unstaged
        self.staged = staged
        self.truncated = truncated
    }
}

public struct ChangedFile: Decodable, Sendable, Hashable {
    public enum Status: String, Decodable, Sendable, Hashable {
        case added, modified, deleted, untracked, conflicted
    }

    public let path: String
    public let status: Status

    public init(path: String, status: Status) {
        self.path = path
        self.status = status
    }
}

/// Which list of changes a file is in: the working tree against the index, or the index against `HEAD`.
public enum ChangeStage: Sendable, Hashable, CaseIterable {
    case unstaged, staged

    public var scope: DiffScope {
        switch self {
        case .unstaged: .unstaged
        case .staged: .staged
        }
    }
}

/// Which of a file's changes a diff shows: one list's, or all of them (`HEAD` against the working tree).
public enum DiffScope: String, Sendable, Hashable {
    case uncommitted, unstaged, staged
}

/// What's read of a file: its text, or a diff of it.
public enum FileRequest: Sendable, Hashable {
    case text(path: String)
    case diff(path: String, DiffScope)
}

/// What there is to show of a file (`Shown` is its `HighlightedCode`) or of its changes (a `CodeDiff`), or why nothing.
public enum FileContent<Shown: Decodable & Sendable & Hashable>: Sendable, Hashable {
    /// `more`: the lines a preview left out.
    case text(Shown, more: Int)
    case unavailable(FileUnavailable)
}

public enum FileUnavailable: String, Decodable, Sendable, Hashable {
    case binary
    case tooLarge = "too_large"
    case missing
    /// It leads out of the checkout.
    case outside
    /// Not a regular file (a submodule), or the system refused it.
    case unreadable
}

extension FileContent: Decodable {
    private enum CodingKeys: String, CodingKey {
        case kind, shown, more, reason
    }

    private enum Kind: String, Decodable {
        case text, unavailable
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .kind) {
        case .text:
            self = .text(
                try container.decode(Shown.self, forKey: .shown),
                more: try container.decode(Int.self, forKey: .more))
        case .unavailable:
            self = .unavailable(try container.decode(FileUnavailable.self, forKey: .reason))
        }
    }
}

/// `session.file`'s and `session.change_diff`'s reply.
struct FileContentReply<Shown: Decodable & Sendable & Hashable>: Decodable, Sendable {
    let content: FileContent<Shown>
}
