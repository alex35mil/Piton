import Foundation

// A question the user is asked, and their answer (`session.answer`). Mirrored from the daemon's `session/question/`.

/// What the user is asked now, whoever asks: everything a client shows. What an option changes comes with the option
/// (`Reveals`), so a client decides nothing.
public struct Question: Decodable, Sendable, Hashable, Identifiable {
    /// What it's for: whether it times out, and its place among others.
    public enum Class: String, Decodable, Sendable {
        /// It pauses an action, which doesn't happen without a yes.
        case approval
        /// Whoever asked waits for what the user says.
        case input
        /// Nothing waits on it.
        case notice
    }

    /// The same for as long as the question is open, however often it shows.
    public let id: String
    public let questionClass: Class
    /// What's asked, in one line.
    public let title: String
    public let asker: Asker
    public let subject: Subject?
    public let notes: [Note]
    public let details: [Detail]
    /// A web page the question is about, to open.
    public let link: String?
    public let fields: [Field]
    /// The first is what a plain yes gives.
    public let answers: [Offered]
    /// When it times out.
    public let deadline: Date?
    /// How many questions wait behind it.
    public let waiting: Int

    private enum CodingKeys: String, CodingKey {
        case id, title, asker, subject, notes, details, link, fields, answers, deadline, waiting
        case questionClass = "class"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        questionClass = try c.decode(Class.self, forKey: .questionClass)
        title = try c.decode(String.self, forKey: .title)
        asker = try c.decode(Asker.self, forKey: .asker)
        subject = try c.decodeIfPresent(Subject.self, forKey: .subject)
        // The daemon leaves out what's empty.
        notes = try c.decodeIfPresent([Note].self, forKey: .notes) ?? []
        details = try c.decodeIfPresent([Detail].self, forKey: .details) ?? []
        link = try c.decodeIfPresent(String.self, forKey: .link)
        fields = try c.decodeIfPresent([Field].self, forKey: .fields) ?? []
        answers = try c.decode([Offered].self, forKey: .answers)
        deadline = try c.decodeIfPresent(Double.self, forKey: .deadline)
            .map { Date(timeIntervalSince1970: $0 / 1000) }
        waiting = try c.decode(Int.self, forKey: .waiting)
    }

    /// Who brought it, with why when they said.
    public struct Asker: Decodable, Sendable, Hashable {
        public enum Kind: String, Decodable, Sendable {
            case agent
            /// Piton itself: it noticed something.
            case piton
            /// Code in pi's process: an extension, a workflow tool.
            case `extension`
        }

        public let kind: Kind
        public let reason: String?
    }

    /// What it's about, shown in full.
    public enum Subject: Sendable, Hashable {
        case command(String)
        /// The new content of one file or more: their diffs are `session.file_review`'s, in the same order.
        case changes([ChangedFile])
        case host(String)
        case toolCall(tool: String, server: String?, arguments: [String: String])
        /// A revision of a preview the agent showed, to open in the Review Panel.
        case preview(PreviewRevisionRef, title: String)
        /// Anything else: a path, a worker, a tracker item.
        case text(String)
    }

    /// A file a question would change.
    public struct ChangedFile: Sendable, Hashable {
        public let path: String
        public let language: String?
        /// What to know about this file: what it controls.
        public let notes: [Note]
    }

    /// A sentence that helps to answer.
    public struct Note: Decodable, Sendable, Hashable {
        public enum Tone: String, Decodable, Sendable {
            case plain
            /// It opens more than it seems.
            case warning
            /// Work is lost.
            case loss
        }

        public let text: String
        public let tone: Tone
    }

    /// A list.
    public struct Detail: Decodable, Sendable, Hashable {
        public enum Role: String, Decodable, Sendable {
            /// It helps to answer: folded until the user opens it.
            case context
            /// Part of what a yes approves: shown whole.
            case approved
        }

        public let title: String
        public let lines: [String]
        public let role: Role
    }

    /// Something the user fills in. Its id is unique in the question.
    public struct Field: Sendable, Hashable, Identifiable {
        public let id: String
        /// Empty when the question's title says it.
        public let label: String
        public let input: Input
    }

    public enum Input: Sendable, Hashable {
        case choice(Choice)
        /// Any number of the options.
        case choices([Option], chosen: [String])
        case text(TextInput)
        /// Several choices, each with its value already chosen.
        case settings([Setting])
    }

    public struct Choice: Decodable, Sendable, Hashable {
        public let options: [Option]
        /// What's chosen as it opens; nil when the user has to choose.
        public let chosen: Picked?
        /// Whether the user can type an answer of their own.
        public let own: Bool
    }

    public struct Option: Sendable, Hashable, Identifiable {
        public let id: String
        public let label: String
        public let description: String?
        public let recommended: Bool
        public let reveals: Reveals
    }

    /// What the question also shows while an option is chosen.
    public struct Reveals: Sendable, Hashable {
        /// Asked instead of the question's title.
        public var title: String?
        public var notes: [Note] = []
        public var details: [Detail] = []
        public var fields: [Field] = []
        public var saves: Saves?
    }

    /// What an answer saves, and where.
    public struct Saves: Decodable, Sendable, Hashable {
        public let file: String
        /// The entry's text, in order.
        public let entry: [EntryPart]
    }

    /// A piece of a saved entry: what the user fills in is part of it.
    public enum EntryPart: Sendable, Hashable {
        case text(String)
        /// A text field's value, inside a TOML string: `\` and `"` are escaped.
        case value(field: String)
        /// The text for the option a choice has.
        case chosen(field: String, texts: [String: String])
    }

    public struct TextInput: Decodable, Sendable, Hashable {
        /// What it holds as it opens.
        public let value: String
        public let placeholder: String?
        public let multiline: Bool
        /// Whether an empty one is refused.
        public let required: Bool
    }

    public struct Setting: Sendable, Hashable, Identifiable {
        public let id: String
        public let label: String
        public let description: String?
        public let choice: Choice
    }

    /// An answer the question offers.
    public struct Offered: Sendable, Hashable, Identifiable {
        public let label: String
        public let offer: Offer
        public var id: QuestionAnswer.Kind { offer.kind }
    }

    public enum Offer: Sendable, Hashable {
        /// `losesWork`: whether work is lost by it.
        case once(losesWork: Bool)
        case untilSettled
        case session
        /// Saved: the fields say what for and where (an option's `Reveals.saves`).
        case always([Field])
        /// `reason`: whether the user can say why, for the agent.
        case deny(reason: Bool)
        case yes
        case no
        /// What the fields hold.
        case send
        case dismiss

        public var kind: QuestionAnswer.Kind {
            switch self {
            case .once: .once
            case .untilSettled: .untilSettled
            case .session: .session
            case .always: .always
            case .deny: .deny
            case .yes: .yes
            case .no: .no
            case .send: .send
            case .dismiss: .dismiss
            }
        }
    }

    /// A choice's value.
    public enum Picked: Sendable, Hashable {
        /// An option, by its id.
        case option(String)
        /// The user's own answer.
        case own(String)

        var json: JSON {
            switch self {
            case .option(let id): .object(["option": .string(id)])
            case .own(let text): .object(["own": .string(text)])
            }
        }
    }
}

/// The user's answer to a question: which one, every field that shows with its value, and why, for a denial.
public struct QuestionAnswer: Sendable, Hashable {
    public enum Kind: String, Decodable, Sendable, Hashable {
        case once
        case untilSettled = "until_settled"
        case session, always, deny, yes, no, send, dismiss
    }

    /// A field's value.
    public enum Given: Sendable, Hashable {
        case text(String)
        /// Options' ids.
        case chosen([String])
        case picked(Question.Picked)
        /// By setting.
        case settings([String: Question.Picked])

        var json: JSON {
            switch self {
            case .text(let text): .string(text)
            case .chosen(let ids): .array(ids.map(JSON.string))
            case .picked(let picked): picked.json
            case .settings(let values): .object(values.mapValues(\.json))
            }
        }
    }

    public let kind: Kind
    public let fields: [String: Given]
    public let reason: String?

    public init(_ kind: Kind, fields: [String: Given] = [:], reason: String? = nil) {
        self.kind = kind
        self.fields = fields
        self.reason = reason
    }

    var json: JSON {
        var object: [String: JSON] = ["answer": .string(kind.rawValue), "fields": .object(fields.mapValues(\.json))]
        if let reason { object["reason"] = .string(reason) }
        return .object(object)
    }
}

// MARK: Decoding

extension Question.Subject: Decodable {
    private enum CodingKeys: String, CodingKey {
        case kind, command, files, host, tool, server, arguments, text, title
    }

    private enum Kind: String, Decodable {
        case command, changes, host, text, preview
        case toolCall = "tool_call"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self =
            switch try c.decode(Kind.self, forKey: .kind) {
            case .command: .command(try c.decode(String.self, forKey: .command))
            case .changes: .changes(try c.decode([Question.ChangedFile].self, forKey: .files))
            case .host: .host(try c.decode(String.self, forKey: .host))
            case .toolCall:
                .toolCall(
                    tool: try c.decode(String.self, forKey: .tool),
                    server: try c.decodeIfPresent(String.self, forKey: .server),
                    arguments: try c.decode([String: String].self, forKey: .arguments))
            case .preview:
                .preview(try PreviewRevisionRef(from: decoder), title: try c.decode(String.self, forKey: .title))
            case .text: .text(try c.decode(String.self, forKey: .text))
            }
    }
}

extension Question.ChangedFile: Decodable {
    private enum CodingKeys: String, CodingKey {
        case path, language, notes
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decode(String.self, forKey: .path)
        language = try c.decodeIfPresent(String.self, forKey: .language)
        notes = try c.decodeIfPresent([Question.Note].self, forKey: .notes) ?? []
    }
}

extension Question.Field: Decodable {
    private enum CodingKeys: String, CodingKey {
        case id, label, kind, options, chosen, settings
    }

    private enum Kind: String, Decodable {
        case choice, choices, text, settings
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        input =
            switch try c.decode(Kind.self, forKey: .kind) {
            case .choice: .choice(try Question.Choice(from: decoder))
            case .choices:
                .choices(
                    try c.decode([Question.Option].self, forKey: .options),
                    chosen: try c.decode([String].self, forKey: .chosen))
            case .text: .text(try Question.TextInput(from: decoder))
            case .settings: .settings(try c.decode([Question.Setting].self, forKey: .settings))
            }
    }
}

extension Question.Option: Decodable {
    private enum CodingKeys: String, CodingKey {
        case id, label, description, recommended, reveals
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        description = try c.decodeIfPresent(String.self, forKey: .description)
        recommended = try c.decode(Bool.self, forKey: .recommended)
        reveals = try c.decodeIfPresent(Question.Reveals.self, forKey: .reveals) ?? Question.Reveals()
    }
}

extension Question.Reveals: Decodable {
    private enum CodingKeys: String, CodingKey {
        case title, notes, details, fields, saves
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        notes = try c.decodeIfPresent([Question.Note].self, forKey: .notes) ?? []
        details = try c.decodeIfPresent([Question.Detail].self, forKey: .details) ?? []
        fields = try c.decodeIfPresent([Question.Field].self, forKey: .fields) ?? []
        saves = try c.decodeIfPresent(Question.Saves.self, forKey: .saves)
    }
}

extension Question.EntryPart: Decodable {
    private enum CodingKeys: String, CodingKey {
        case text, value, chosen
    }

    private struct Chosen: Decodable {
        let field: String
        let texts: [String: String]
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let text = try c.decodeIfPresent(String.self, forKey: .text) {
            self = .text(text)
        } else if let field = try c.decodeIfPresent(String.self, forKey: .value) {
            self = .value(field: field)
        } else {
            let chosen = try c.decode(Chosen.self, forKey: .chosen)
            self = .chosen(field: chosen.field, texts: chosen.texts)
        }
    }
}

extension Question.Setting: Decodable {
    private enum CodingKeys: String, CodingKey {
        case id, label, description
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        description = try c.decodeIfPresent(String.self, forKey: .description)
        choice = try Question.Choice(from: decoder)
    }
}

extension Question.Offered: Decodable {
    private enum CodingKeys: String, CodingKey {
        case label, answer, fields, reason
        case losesWork = "loses_work"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decode(String.self, forKey: .label)
        offer =
            switch try c.decode(QuestionAnswer.Kind.self, forKey: .answer) {
            case .once: .once(losesWork: try c.decode(Bool.self, forKey: .losesWork))
            case .untilSettled: .untilSettled
            case .session: .session
            case .always: .always(try c.decode([Question.Field].self, forKey: .fields))
            case .deny: .deny(reason: try c.decode(Bool.self, forKey: .reason))
            case .yes: .yes
            case .no: .no
            case .send: .send
            case .dismiss: .dismiss
            }
    }
}

extension Question.Picked: Decodable {
    private enum CodingKeys: String, CodingKey {
        case option, own
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let id = try c.decodeIfPresent(String.self, forKey: .option) {
            self = .option(id)
        } else {
            self = .own(try c.decode(String.self, forKey: .own))
        }
    }
}
