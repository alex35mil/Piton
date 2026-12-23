import Foundation

/// The models new sessions start with (`[sessions.defaults] models`), as the host sends and takes them: a profile by its
/// name, with what it sets, or models of their own.
public enum SettingModels: Codable, Sendable, Hashable {
    case profile(name: String, choice: ModelChoice)
    case own(ModelChoice)

    private enum Keys: String, CodingKey { case kind, name, choice }

    /// A Models setting's value; nil when no file sets it (pi's defaults).
    public init?(_ value: JSON) {
        guard let models = try? value.decode(SettingModels.self) else { return nil }
        self = models
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let choice = try c.decode(ModelChoice.self, forKey: .choice)
        switch try c.decode(String.self, forKey: .kind) {
        case "profile": self = .profile(name: try c.decode(String.self, forKey: .name), choice: choice)
        case "own": self = .own(choice)
        case let kind: throw UnknownVariant(kind: "setting models", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .profile(let name, let choice):
            try c.encode("profile", forKey: .kind)
            try c.encode(name, forKey: .name)
            try c.encode(choice, forKey: .choice)
        case .own(let choice):
            try c.encode("own", forKey: .kind)
            try c.encode(choice, forKey: .choice)
        }
    }

    /// What it comes to, whichever way it's set.
    public var choice: ModelChoice {
        switch self {
        case .profile(_, let choice), .own(let choice): choice
        }
    }

    /// The profile it names.
    public var profile: String? {
        switch self {
        case .profile(let name, _): name
        case .own: nil
        }
    }

    /// As `settings.set` takes it.
    public var json: JSON {
        // Encoding a plain value can't fail.
        (try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(self))) ?? .null
    }
}
