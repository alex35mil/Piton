import Foundation

/// A model, as pi names it: a provider and the model's id there.
public struct ModelRef: Sendable, Hashable, Codable {
    public let provider: String
    public let id: String

    public init(provider: String, id: String) {
        self.provider = provider
        self.id = id
    }
}

/// A configured name stays intact. Only a picker row identifies a provider and model separately.
public enum ModelSelection: Sendable, Hashable, Codable {
    case pattern(String)
    case exact(ModelRef)

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if let pattern = try? c.decode(String.self) {
            self = .pattern(pattern)
        } else {
            self = .exact(try c.decode(ModelRef.self))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .pattern(let pattern): try c.encode(pattern)
        case .exact(let ref): try c.encode(ref)
        }
    }

    public var label: String {
        switch self {
        case .pattern(let pattern): pattern
        case .exact(let ref): ref.id
        }
    }

    public var qualifiedName: String {
        switch self {
        case .pattern(let pattern): pattern
        case .exact(let ref): "\(ref.provider)/\(ref.id)"
        }
    }
}

/// pi's thinking levels, lowest first. `xhigh` and `max` exist only on models that support them.
public enum ThinkingLevel: String, Sendable, Hashable, Codable, CaseIterable {
    case off
    case minimal
    case low
    case medium
    case high
    case xhigh
    case max
}

/// A follower uses the live level unless pinned. A fixed model without a level uses pi's default.
public enum Reviewer: Sendable, Hashable, Codable {
    case follow(ThinkingLevel?)
    case fixed(ModelSelection, ThinkingLevel?)

    private enum Keys: String, CodingKey { case kind, model, thinking }
    private enum Kind: String, Codable { case follow, fixed }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let level = try c.decodeIfPresent(ThinkingLevel.self, forKey: .thinking)
        switch try c.decode(Kind.self, forKey: .kind) {
        case .follow: self = .follow(level)
        case .fixed: self = .fixed(try c.decode(ModelSelection.self, forKey: .model), level)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .follow(let level):
            try c.encode(Kind.follow, forKey: .kind)
            try c.encodeIfPresent(level, forKey: .thinking)
        case .fixed(let model, let level):
            try c.encode(Kind.fixed, forKey: .kind)
            try c.encode(model, forKey: .model)
            try c.encodeIfPresent(level, forKey: .thinking)
        }
    }
}

/// The reviewers a session's reviews use, as the daemon keeps and sends them: a list, which has one reviewer until reviews
/// run several. Another length doesn't decode, so the app never shows a part of what's set.
struct Reviewers: Codable {
    let one: Reviewer

    init(_ one: Reviewer) { self.one = one }

    init(from decoder: Decoder) throws {
        let list = try [Reviewer](from: decoder)
        guard let one = list.first, list.count == 1 else {
            throw DecodingError.dataCorrupted(
                .init(codingPath: decoder.codingPath, debugDescription: "\(list.count) reviewers instead of one"))
        }
        self.one = one
    }

    func encode(to encoder: Encoder) throws { try [one].encode(to: encoder) }
}

/// The model and thinking level chosen for a session's launch: either may be left to pi's default.
public struct ModelChoice: Sendable, Hashable, Codable {
    public var model: ModelSelection?
    public var thinking: ThinkingLevel?

    public var reviewer: Reviewer
    public var titles: String?

    public init(
        model: ModelSelection? = nil, thinking: ThinkingLevel? = nil, reviewer: Reviewer = .follow(nil),
        titles: String? = nil
    ) {
        self.reviewer = reviewer
        self.titles = titles
        self.model = model
        self.thinking = thinking
    }

    private enum Keys: String, CodingKey { case model, thinking, reviewers, titles }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        model = try c.decodeIfPresent(ModelSelection.self, forKey: .model)
        thinking = try c.decodeIfPresent(ThinkingLevel.self, forKey: .thinking)
        reviewer = try c.decode(Reviewers.self, forKey: .reviewers).one
        titles = try c.decodeIfPresent(String.self, forKey: .titles)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        try c.encodeIfPresent(model, forKey: .model)
        try c.encodeIfPresent(thinking, forKey: .thinking)
        try c.encode(Reviewers(reviewer), forKey: .reviewers)
        try c.encodeIfPresent(titles, forKey: .titles)
    }

    /// Nothing chosen: pi's defaults.
    public static let defaults = ModelChoice()

    public var isEmpty: Bool { self == .defaults }

    var json: JSON {
        (try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(self))) ?? .object([:])
    }
}

/// A model a session can use, with the thinking levels it supports.
public struct ModelOption: Sendable, Hashable, Codable, Identifiable {
    public let provider: String
    public let id: String
    public let name: String
    /// The levels it supports, lowest first; `[.off]` for a model that doesn't reason.
    public let thinking: [ThinkingLevel]
    public let defaultThinking: ThinkingLevel?

    public init(
        provider: String, id: String, name: String, thinking: [ThinkingLevel], defaultThinking: ThinkingLevel? = nil
    ) {
        self.provider = provider
        self.id = id
        self.name = name
        self.defaultThinking = defaultThinking
        self.thinking = thinking
    }

    public var ref: ModelRef { ModelRef(provider: provider, id: id) }
    /// Whether it reasons: it has levels beyond `off`.
    public var reasons: Bool { thinking.contains { $0 != .off } }

    private enum Keys: String, CodingKey {
        case provider, id, name, thinking
        case defaultThinking = "default_thinking"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        provider = try c.decode(String.self, forKey: .provider)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        defaultThinking = try c.decodeIfPresent(ThinkingLevel.self, forKey: .defaultThinking)
        // A level a newer pi adds is left out, not a failure.
        thinking = try c.decode([String].self, forKey: .thinking).compactMap(ThinkingLevel.init(rawValue:))
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        try c.encode(provider, forKey: .provider)
        try c.encode(id, forKey: .id)
        try c.encode(name, forKey: .name)
        try c.encodeIfPresent(defaultThinking, forKey: .defaultThinking)
        try c.encode(thinking, forKey: .thinking)
    }
}

/// The models a session can use, and what it starts with when nothing is chosen.
public struct ModelList: Sendable, Hashable, Decodable {
    private let providers: [String]
    public let models: [ModelOption]
    public let defaults: Defaults
    /// For a chat's live session, the model and level the chat's default is now: this list is its pi's, whose
    /// `defaults` are what the session runs on. Nil when the host can't say.
    public let chatDefault: ChatDefault?
    public let profiles: [String: ModelChoice]

    public struct ChatDefault: Sendable, Hashable, Decodable {
        public let model: ModelRef
        public let thinking: ThinkingLevel
    }

    public struct Defaults: Sendable, Hashable, Decodable {
        /// pi's default model; none when no model is usable.
        public let model: ModelRef?
        public let thinking: ThinkingLevel

        public init(model: ModelRef?, thinking: ThinkingLevel) {
            self.model = model
            self.thinking = thinking
        }
    }

    public init(providers: [String], models: [ModelOption], defaults: Defaults) {
        self.providers = providers
        self.models = models
        self.defaults = defaults
        chatDefault = nil
        profiles = [:]
    }

    private enum Keys: String, CodingKey {
        case providers, models
        case defaults = "default"
        case chatDefault = "chat_default"
        case profiles
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        providers = try c.decode([String].self, forKey: .providers)
        models = try c.decode([ModelOption].self, forKey: .models)
        defaults = try c.decode(Defaults.self, forKey: .defaults)
        chatDefault = try c.decodeIfPresent(ChatDefault.self, forKey: .chatDefault)
        profiles = try c.decodeIfPresent([String: ModelChoice].self, forKey: .profiles) ?? [:]
    }

    public func option(_ ref: ModelRef?) -> ModelOption? {
        guard let ref else { return nil }
        return models.first { $0.ref == ref }
    }

    /// Display only. A thinking edit must not turn a configured name into a picker selection.
    public func option(for selection: ModelSelection) -> ModelOption? {
        switch selection {
        case .exact(let ref): return option(ref)
        case .pattern(let pattern):
            let name = pattern.lowercased()
            let provider = providers.filter { name.hasPrefix($0.lowercased() + "/") }
                .max { $0.count < $1.count }
            return models.first { $0.provider == provider && "\($0.provider)/\($0.id)".lowercased() == name }
        }
    }

    /// The listed model a title pattern names: a pi model pattern, which may end in a thinking level (`p/m:off`, the
    /// level dropped: titles think at their model's default). Display only, as `option(for:)`.
    public func option(forTitles pattern: String) -> ModelOption? {
        if let model = option(for: .pattern(pattern)) { return model }
        guard let colon = pattern.lastIndex(of: ":"),
            ThinkingLevel(rawValue: pattern[pattern.index(after: colon)...].lowercased()) != nil
        else { return nil }
        return option(for: .pattern(String(pattern[..<colon])))
    }

    /// What a session launches with for `choice`: the chosen model (else pi's default) and level (else pi's default),
    /// the level within what that model supports.
    public func effective(_ choice: ModelChoice) -> (model: ModelOption?, thinking: ThinkingLevel) {
        let model: ModelOption?
        if let selection = choice.model {
            model = option(for: selection)
        } else {
            model = option(defaults.model)
        }
        let wanted =
            choice.thinking ?? (choice.model == nil ? defaults.thinking : model?.defaultThinking ?? defaults.thinking)
        return (model, model.map { Self.clamp(wanted, to: $0.thinking) } ?? wanted)
    }

    /// pi's clamping: the wanted level when supported, else the nearest supported one above it, else below it.
    public static func clamp(_ level: ThinkingLevel, to supported: [ThinkingLevel]) -> ThinkingLevel {
        if supported.contains(level) { return level }
        let all = ThinkingLevel.allCases
        guard let index = all.firstIndex(of: level) else { return supported.first ?? .off }
        if let above = all[index...].first(where: supported.contains) { return above }
        return all[..<index].last(where: supported.contains) ?? .off
    }
}

/// The model names the app has seen in loaded lists, while it runs: what a model select names before its own list
/// loads, so a session's model keeps its name through every step of its creation. A model is remembered by its
/// reference and its `provider/id` in lowercase (how `ModelList.option(for:)` matches a configured name), and pi's
/// default model by project.
public struct ModelNames: Sendable, Hashable {
    private var byName: [String: String] = [:]
    private var defaults: [ProjectID: String] = [:]

    public init() {}

    /// Remembers every model `list` names, and its default model as `project`'s (none for a list of no project).
    public mutating func remember(_ list: ModelList, project: ProjectID?) {
        for model in list.models {
            byName[Self.key(model.provider, model.id)] = model.name
        }
        if let project, let model = list.option(list.defaults.model) { defaults[project] = model.name }
    }

    /// The name of the model `choice` starts with in `project`: the chosen one, else the project's default.
    public func name(for choice: ModelChoice, project: ProjectID) -> String? {
        choice.model.map(name(of:)) ?? defaults[project]
    }

    /// The name a list gave the model `selection` names.
    public func name(of selection: ModelSelection) -> String? {
        switch selection {
        case .exact(let ref): byName[Self.key(ref.provider, ref.id)]
        case .pattern(let pattern): byName[pattern.lowercased()]
        }
    }

    /// A model's name where there's little room: without what says whose it is (`Claude Opus` is `Opus`, `OpenAI: GPT-5` is
    /// `GPT-5`, `openai/gpt-5` is `gpt-5`) and a note in parentheses after it (`(latest)`). Its version stays: two versions of
    /// one model can be listed.
    public static func short(_ name: String) -> String {
        var short = Substring(name)
        if let vendor = short.range(of: ": ") { short = short[vendor.upperBound...] }
        // A `provider/id`, where there's no name.
        if !short.contains(" "), let slash = short.lastIndex(of: "/") { short = short[short.index(after: slash)...] }
        if short.hasPrefix("Claude ") { short = short.dropFirst("Claude ".count) }
        if short.hasSuffix(")"), let note = short.range(of: " (", options: .backwards) {
            short = short[..<note.lowerBound]
        }
        return short.isEmpty ? name : String(short)
    }

    private static func key(_ provider: String, _ id: String) -> String {
        "\(provider)/\(id)".lowercased()
    }
}

/// What `models.list` lists for: a prompt box, or the settings that belong to no project (the defaults and the profiles).
public enum ModelsFor: Sendable, Hashable {
    case prompt(PromptPlace)
    case settings
}
