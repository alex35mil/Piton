import Foundation

/// Something a prompt box offers to complete what's being typed.
public struct Suggestion: Identifiable, Sendable, Hashable {
    /// More about it.
    public enum Detail: Sendable, Hashable {
        case prose(String)
        /// Where it is, whose both ends matter.
        case path(String)
    }

    public let id: String
    public let title: String
    public let detail: Detail?
    /// What it is, in a word.
    public let kind: String
    /// The title's characters the typed text matched.
    public let matched: [String.Index]

    public init(id: String, title: String, detail: Detail? = nil, kind: String, matched: [String.Index] = []) {
        self.id = id
        self.title = title
        self.detail = detail
        self.kind = kind
        self.matched = matched
    }
}

/// The suggestions for what's typed, best first, and the one the keys are on. Never empty.
public struct SuggestionList: Sendable, Hashable {
    public let rows: [Suggestion]
    public private(set) var index = 0

    /// Nil: nothing to offer.
    public init?(_ rows: [Suggestion]) {
        guard !rows.isEmpty else { return nil }
        self.rows = rows
    }

    public var selected: Suggestion { rows[index] }

    /// Moves the selection, which stops at the ends.
    public mutating func move(by offset: Int) {
        index = min(max(index + offset, 0), rows.count - 1)
    }
}
