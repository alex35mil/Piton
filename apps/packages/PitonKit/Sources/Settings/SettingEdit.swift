import Foundation

extension SettingValueType {
    /// A setting's value as text, to show it: lists one item per line (a pair with a comma between its halves); a map one `key = value` per line; a list item
    /// with options by its name.
    public func text(_ value: JSON) -> String {
        switch value {
        case .array(let items): items.map(Self.scalar).joined(separator: "\n")
        case .object(let map):
            map.keys.sorted().map { "\($0) = \(Self.scalar(map[$0] ?? .null))" }.joined(separator: "\n")
        case .null: ""
        case .bool, .integer, .number, .string: Self.scalar(value)
        }
    }

    /// Edited text as a value for `settings.set`, for the types edited in a text field (text, numbers, durations).
    /// Empty text resets to the default (`.null`); nil when the text isn't a value of this type, or the type isn't
    /// edited as text (lists and maps have their own editors).
    public func parse(_ input: String) -> JSON? {
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return .null }
        switch self {
        // The host splits a command line, and refuses one with an open quote.
        case .text, .commandLine: return .string(trimmed)
        case .integer(let min, let max, _, _):
            return Int64(trimmed).flatMap { (Int64(min)...Int64(max)).contains($0) ? JSON.integer($0) : nil }
        case .duration(let never):
            return (never && trimmed == "never") || Self.isDuration(trimmed) ? .string(trimmed) : nil
        case .bool: return ["true": JSON.bool(true), "false": .bool(false)][trimmed]
        case .choice(let options): return options.contains { $0.name == trimmed } ? .string(trimmed) : nil
        case .token(let type): return type.parse(trimmed)
        case .textList, .choiceList, .map, .models, .modelProfiles, .textPairs, .sessionWidgets, .flags,
            .integerOrWord:
            return nil
        }
    }

    /// A positive whole number and one unit (`ms`, `s`, `m`, `h`), as the daemon's host file takes it. Its own
    /// limits (too long) are the daemon's to refuse.
    private static func isDuration(_ text: String) -> Bool {
        guard let split = text.firstIndex(where: { !$0.isASCII || !$0.isNumber }) else { return false }
        let digits = text[..<split]
        let unit = text[split...]
        return !digits.isEmpty && digits.contains { $0 != "0" } && ["ms", "s", "m", "h"].contains(unit)
    }

    private static func scalar(_ value: JSON) -> String {
        switch value {
        case .string(let s): s
        case .integer(let n): String(n)
        case .number(let n): String(n)
        case .bool(let b): String(b)
        case .null: ""
        case .object(let table): table["name"]?.string ?? String(describing: value)
        // A pair in a list of them.
        case .array(let items): items.map(scalar).joined(separator: ", ")
        }
    }
}
