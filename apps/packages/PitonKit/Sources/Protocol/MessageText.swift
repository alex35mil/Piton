import Foundation

// A message as the user composes it. Mirrored from the daemon: see `Protocol.swift` (`cli/src/session/message_text.rs`).

/// Something the user points the agent at.
public enum Reference: Codable, Sendable, Hashable {
    /// A file of the session's checkout, by its path from the checkout's top folder.
    case file(path: String)
    /// Another agent of the project, by the name it had when it was chosen.
    case agent(AgentAddress, name: String)
    /// A long text they pasted, which the agent gets whole.
    case paste(Paste)

    /// The most characters of an agent's name a chip shows: a title can be longer than a phone's prompt box.
    private static let longestName = 32

    /// What its chip shows: a file's folder and name, an agent's name, cut when it's long, or how long a paste is. The core's
    /// `Reference::label` is the same.
    public var label: String {
        switch self {
        case .file(let path):
            path.split(separator: "/", omittingEmptySubsequences: false).suffix(2).joined(separator: "/")
        case .agent(_, let name): Self.cut(name)
        case .paste(let paste): paste.label
        }
    }

    /// Counted in Unicode scalars, as the core counts: Find matches what a chip shows.
    private static func cut(_ name: String) -> String {
        guard name.unicodeScalars.count > longestName else { return name }
        let start = String(name.unicodeScalars.prefix(longestName))
        return String(start.reversed().drop(while: \.isWhitespace).reversed()) + "…"
    }

    /// All of what it points at, in words: a file's whole path, an agent's whole name, a paste's text.
    public var target: String {
        switch self {
        case .file(let path): path
        case .agent(_, let name): name
        case .paste(let paste): paste.text
        }
    }

    var json: JSON {
        switch self {
        case .file(let path): .object(["kind": .string("file"), "path": .string(path)])
        case .agent(let agent, let name):
            .object(["kind": .string("agent"), "agent": agent.json, "name": .string(name)])
        case .paste(let paste): .object(["kind": .string("paste"), "text": .string(paste.text)])
        }
    }

    private enum CodingKeys: String, CodingKey { case kind, path, agent, name, text, content }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "file": self = .file(path: try c.decode(String.self, forKey: .path))
        case "agent":
            self = .agent(
                try c.decode(AgentAddress.self, forKey: .agent), name: try c.decode(String.self, forKey: .name))
        case "paste":
            self = .paste(
                Paste(
                    text: try c.decode(String.self, forKey: .text),
                    content: try c.decodeIfPresent(Paste.Content.self, forKey: .content)))
        case let kind: throw UnknownVariant(kind: "reference", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .file(let path):
            try c.encode("file", forKey: .kind)
            try c.encode(path, forKey: .path)
        case .agent(let agent, let name):
            try c.encode("agent", forKey: .kind)
            try c.encode(agent, forKey: .agent)
            try c.encode(name, forKey: .name)
        case .paste(let paste):
            try c.encode("paste", forKey: .kind)
            try c.encode(paste.text, forKey: .text)
        }
    }
}

/// A pasted text, exactly as it was.
public struct Paste: Sendable, Hashable {
    /// What the core takes the text for. It decides how the text shows, and never what it is.
    public enum Content: Decodable, Sendable, Hashable {
        case text
        /// Code, in this language when it's one the core knows.
        case code(language: String?)

        private enum CodingKeys: String, CodingKey { case kind, language }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "text": self = .text
            case "code": self = .code(language: try c.decodeIfPresent(String.self, forKey: .language))
            case let kind: throw UnknownVariant(kind: "paste's content", value: kind)
            }
        }
    }

    public let text: String
    /// Nil until the core said.
    public let content: Content?

    public init(text: String, content: Content? = nil) {
        self.text = text
        self.content = content
    }

    /// The most lines, and the most characters, a pasted text has without being a chip: as in pi's own editor.
    static let mostLines = 10
    static let mostCharacters = 1000

    /// `text` as a chip, when it's long enough for one.
    public init?(long text: String) {
        guard Self.lines(text) > Self.mostLines || text.unicodeScalars.count > Self.mostCharacters else { return nil }
        self.init(text: text)
    }

    /// How long it is: its lines, or its characters when it has few of those. The core's `Paste::label` is the same.
    public var label: String {
        let lines = Self.lines(text)
        let (count, unit) =
            lines > Self.mostLines ? (lines, "lines") : (text.unicodeScalars.count, "characters")
        return "Pasted \(count.formatted(.number.locale(Locale(identifier: "en_US")))) \(unit)"
    }

    /// By scalars: a Windows line ending is one `Character`, which isn't a line break to `String`'s own.
    private static func lines(_ text: String) -> Int {
        let scalars = text.unicodeScalars
        guard let last = scalars.last else { return 0 }
        return scalars.count { $0 == "\n" } + (last == "\n" ? 0 : 1)
    }

    /// The same text is the same paste: what it's taken for follows from it, and may not be known yet.
    public static func == (a: Paste, b: Paste) -> Bool { a.text == b.text }

    public func hash(into hasher: inout Hasher) { hasher.combine(text) }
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
