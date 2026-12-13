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
    case fixed(ModelRef, ThinkingLevel?)

    private enum Keys: String, CodingKey { case kind, model, thinking }
    private enum Kind: String, Codable { case follow, fixed }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let level = try c.decodeIfPresent(ThinkingLevel.self, forKey: .thinking)
        switch try c.decode(Kind.self, forKey: .kind) {
        case .follow: self = .follow(level)
        case .fixed: self = .fixed(try c.decode(ModelRef.self, forKey: .model), level)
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

/// The model and thinking level chosen for a session's launch: either may be left to pi's default.
public struct ModelChoice: Sendable, Hashable, Codable {
    public var model: ModelRef?
    public var thinking: ThinkingLevel?

    public var reviewer: Reviewer
    public var titles: String?

    public init(
        model: ModelRef? = nil, thinking: ThinkingLevel? = nil, reviewer: Reviewer = .follow(nil), titles: String? = nil
    ) {
        self.reviewer = reviewer
        self.titles = titles
        self.model = model
        self.thinking = thinking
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
    public let models: [ModelOption]
    public let defaults: Defaults
    public let profiles: [String: ModelChoice]

    public struct Defaults: Sendable, Hashable, Decodable {
        /// pi's default model; none when no model is usable.
        public let model: ModelRef?
        public let thinking: ThinkingLevel

        public init(model: ModelRef?, thinking: ThinkingLevel) {
            self.model = model
            self.thinking = thinking
        }
    }

    public init(models: [ModelOption], defaults: Defaults) {
        self.models = models
        self.defaults = defaults
        profiles = [:]
    }

    private enum Keys: String, CodingKey {
        case models
        case defaults = "default"
        case profiles
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        models = try c.decode([ModelOption].self, forKey: .models)
        defaults = try c.decode(Defaults.self, forKey: .defaults)
        profiles = try c.decodeIfPresent([String: ModelChoice].self, forKey: .profiles) ?? [:]
    }

    public func option(_ ref: ModelRef?) -> ModelOption? {
        guard let ref else { return nil }
        return models.first { $0.ref == ref }
    }

    /// What a session launches with for `choice`: the chosen model (else pi's default) and level (else pi's default),
    /// the level within what that model supports.
    public func effective(_ choice: ModelChoice) -> (model: ModelOption?, thinking: ThinkingLevel) {
        let model = option(choice.model ?? defaults.model)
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

/// What `models.list` lists for: a session (live: its pi's; a first run not launched: its project's), or a new
/// session's target.
public enum ModelsFor: Sendable, Hashable {
    case session(SessionKey)
    case target(DraftTarget)
}
