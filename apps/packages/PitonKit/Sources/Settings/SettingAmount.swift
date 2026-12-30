import Foundation

/// How a number setting is changed: its range, how much a tap on + or − moves it, and the unit after it. The host sends
/// one with every number it lets the apps change.
public struct SettingAmount: Codable, Sendable, Hashable {
    public let min: Double
    /// Nil: as large as wanted.
    public let max: Double?
    public let step: Double
    /// `pt`, `%`, `s`.
    public let unit: String?
    /// Only whole numbers: a typed fraction is rounded.
    public var whole = false

    enum CodingKeys: String, CodingKey { case min, max, step, unit }

    public init(min: Double, max: Double?, step: Double, unit: String? = nil, whole: Bool = false) {
        self.min = min
        self.max = max
        self.step = step
        self.unit = unit
        self.whole = whole
    }

    public enum Direction: Sendable {
        case down, up
    }

    /// `value` a step further, kept in the range.
    public func stepped(_ value: Double, _ direction: Direction) -> Double {
        switch direction {
        case .down: clamped(value - step)
        case .up: clamped(value + step)
        }
    }

    /// `value` in the range, without the noise adding fractions leaves (0.1 + 0.2).
    public func clamped(_ value: Double) -> Double {
        let kept = Swift.min(Swift.max(value, min), max ?? .infinity)
        return whole ? kept.rounded() : (kept * 1e6).rounded() / 1e6
    }

    /// A typed number, kept in the range; nil when it isn't one. A comma is a decimal point: some keyboards have no
    /// other.
    public func parse(_ text: String) -> Double? {
        let text = text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: ".")
        return Double(text).flatMap { $0.isFinite ? clamped($0) : nil }
    }

    /// `value` as it's typed: no trailing `.0`.
    public static func digits(_ value: Double) -> String {
        value.rounded() == value && abs(value) < 1e15 ? String(Int64(value)) : String(value)
    }

    /// `value` with its unit: `16 pt`.
    public func text(_ value: Double) -> String {
        unit.map { "\(Self.digits(value)) \($0)" } ?? Self.digits(value)
    }
}

/// The value of a setting that's a whole number or a word (`SettingValueType.integerOrWord`).
public enum SettingNumberOrWord: Sendable, Hashable {
    case number(Int)
    case word

    /// What the host's `value` says: any value that isn't a number is the word, the only other one it takes.
    public init(_ value: JSON) {
        switch value {
        case .integer(let number): self = .number(Int(number))
        case .null, .bool, .number, .string, .array, .object: self = .word
        }
    }

    /// As the host takes it, the word as `word` writes it.
    public func json(word: SettingChoice) -> JSON {
        switch self {
        case .number(let number): .integer(Int64(number))
        case .word: .string(word.name)
        }
    }
}

extension SettingValueType {
    /// How a whole-number setting is changed, as the host says (a number or a word's: when it's a number); nil for
    /// every other type (a theme token's is its `TokenType`'s).
    public var amount: SettingAmount? {
        switch self {
        case .integer(let min, let max, let step, let unit):
            SettingAmount(min: Double(min), max: Double(max), step: Double(step), unit: unit, whole: true)
        case .integerOrWord(let amount, _, _, _): amount
        case .bool, .text, .commandLine, .textList, .duration, .choice, .choiceList, .map, .models, .modelProfiles,
            .textPairs,
            .sessionWidgets, .flags, .token:
            nil
        }
    }
}
