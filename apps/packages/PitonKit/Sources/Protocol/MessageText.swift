import Foundation

// A message as the user composes it. Mirrored from the daemon: see `Protocol.swift` (`cli/src/session/message_text.rs`).

/// Something the user points the agent at.
public enum Reference: Codable, Sendable, Hashable {
    /// A file of the session's checkout, by its path from the checkout's top folder.
    case file(path: String)

    /// What its chip shows: a file's folder and name. The core's `Reference::label` is the same.
    public var label: String {
        switch self {
        case .file(let path):
            path.split(separator: "/", omittingEmptySubsequences: false).suffix(2).joined(separator: "/")
        }
    }

    /// All of what it points at, in words: a file's whole path.
    public var target: String {
        switch self {
        case .file(let path): path
        }
    }

    var json: JSON {
        switch self {
        case .file(let path): .object(["kind": .string("file"), "path": .string(path)])
        }
    }

    private enum CodingKeys: String, CodingKey { case kind, path }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "file": self = .file(path: try c.decode(String.self, forKey: .path))
        case let kind: throw UnknownVariant(kind: "reference", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .file(let path):
            try c.encode("file", forKey: .kind)
            try c.encode(path, forKey: .path)
        }
    }
}

/// Text with references at their places. How the agent gets a reference is the core's to say.
public struct MessageText: Codable, Sendable, Hashable, ExpressibleByStringLiteral {
    public enum Part: Codable, Sendable, Hashable {
        case text(String)
        case reference(Reference)

        private enum CodingKeys: String, CodingKey { case text, reference }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            if let text = try c.decodeIfPresent(String.self, forKey: .text) {
                self = .text(text)
            } else {
                self = .reference(try c.decode(Reference.self, forKey: .reference))
            }
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            switch self {
            case .text(let text): try c.encode(text, forKey: .text)
            case .reference(let reference): try c.encode(reference, forKey: .reference)
            }
        }
    }

    /// In order: no empty text, and no two texts side by side.
    public let parts: [Part]

    public init(_ parts: [Part]) {
        var joined: [Part] = []
        for part in parts {
            switch (joined.last, part) {
            case (_, .text("")): break
            case (.text(let before)?, .text(let text)): joined[joined.count - 1] = .text(before + text)
            case (_, .text), (_, .reference): joined.append(part)
            }
        }
        self.parts = joined
    }

    public init(_ text: String = "") { self.init([.text(text)]) }

    public init(stringLiteral text: String) { self.init(text) }

    public init(from decoder: Decoder) throws {
        self.init(try decoder.singleValueContainer().decode([Part].self))
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(parts)
    }

    public var isEmpty: Bool { parts.isEmpty }

    /// Whether there's nothing in it but spaces and line breaks.
    public var isBlank: Bool { trimmed.isEmpty }

    /// Without the spaces and line breaks at its ends.
    public var trimmed: MessageText {
        var parts = parts
        if case .text(let first)? = parts.first {
            parts[0] = .text(String(first.drop(while: \.isWhitespace)))
        }
        if case .text(let last)? = parts.last {
            parts[parts.count - 1] = .text(String(last.reversed().drop(while: \.isWhitespace).reversed()))
        }
        return MessageText(parts)
    }

    /// As plain text, for other apps: each reference by what it points at.
    public var plain: String { joined(\.target) }

    /// Its first line as a list shows it, each reference by its label.
    public var firstLine: String? { joined(\.label).split(separator: "\n").first.map(String.init) }

    private func joined(_ name: (Reference) -> String) -> String {
        parts.map { part in
            switch part {
            case .text(let text): text
            case .reference(let reference): name(reference)
            }
        }.joined()
    }

    var json: JSON {
        .array(
            parts.map { part in
                switch part {
                case .text(let text): .object(["text": .string(text)])
                case .reference(let reference): .object(["reference": reference.json])
                }
            })
    }
}

/// A reference in a sent or queued message's text, which has `written` wherever it is.
public struct WrittenReference: Codable, Sendable, Hashable {
    public let written: String
    public let reference: Reference

    public init(written: String, reference: Reference) {
        self.written = written
        self.reference = reference
    }

    var json: JSON { .object(["written": .string(written), "reference": reference.json]) }
}
