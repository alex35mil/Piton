import Foundation

/// The values of one filter as the user goes through them with the keys: ones to check, narrowed by what's typed.
public struct SessionFilterList: Sendable, Hashable {
    public let kind: SessionCriterion.Kind
    /// All its values, as they were when it opened: rows don't move while the user checks them.
    private let all: [SessionFilterChoices.Choice]
    public private(set) var query: String
    public private(set) var rows: [SessionFilterChoices.Choice]
    /// The row the keys are on.
    public private(set) var index: Int
    /// Whether Tab or a click changed a check since it opened: Enter only closes it then.
    public private(set) var changed = false
    /// The Tabs just pressed, which Shift-Tab takes back: the row each was on, and the filter's values before it.
    private var tabs: [Tab] = []

    private struct Tab: Sendable, Hashable {
        let index: Int
        let chosen: [SessionCriterion]
    }

    /// It starts on the first checked value (`onChosen`), else on the first that would leave something.
    init(
        _ kind: SessionCriterion.Kind, query: String, filter: SessionFilter, choices: SessionFilterChoices,
        onChosen: Bool
    ) {
        self.kind = kind
        self.query = query
        all = choices.choices(kind)
        rows = []
        index = 0
        narrow(query)
        if onChosen, let chosen = rows.firstIndex(where: { filter.has($0.criterion) }) { index = chosen }
    }

    /// The values of `kind` with nothing typed, on the first checked one.
    public init(_ kind: SessionCriterion.Kind, filter: SessionFilter, choices: SessionFilterChoices) {
        self.init(kind, query: "", filter: filter, choices: choices, onChosen: true)
    }

    /// Whether it has more values than are found at a glance: a search field helps.
    public var isLong: Bool { all.count > 8 }

    public var highlighted: SessionFilterChoices.Choice? { rows.indices.contains(index) ? rows[index] : nil }

    public mutating func narrow(_ query: String) {
        self.query = query
        tabs = []
        rows =
            query.isEmpty
            ? all : all.filter { $0.name.range(of: query, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
        index = rows.firstIndex { $0.count > 0 } ?? 0
    }

    public mutating func move(by offset: Int) {
        tabs = []
        guard !rows.isEmpty else { return }
        index = (index + offset + rows.count) % rows.count
    }

    /// Checks or unchecks the row and goes on to the next, past the last to the first.
    public mutating func tab(_ filter: inout SessionFilter) {
        guard let highlighted else { return }
        tabs.append(Tab(index: index, chosen: filter.chosen(kind)))
        filter.toggle(highlighted.criterion)
        changed = true
        index = (index + 1) % rows.count
    }

    /// Takes back the Tab just pressed, then the one before it. With none, it unchecks the row it's on and goes up: it never
    /// checks one.
    public mutating func shiftTab(_ filter: inout SessionFilter) {
        if let tab = tabs.popLast() {
            index = tab.index
            filter.set(kind, to: tab.chosen)
            return
        }
        if let highlighted, filter.has(highlighted.criterion) {
            filter.toggle(highlighted.criterion)
            changed = true
        }
        index = max(index - 1, 0)
    }

    /// Checks the row, unless one was checked or unchecked already: then what's checked is what the user wants.
    public func enter(_ filter: inout SessionFilter) {
        guard !changed, let highlighted, !filter.has(highlighted.criterion) else { return }
        filter.toggle(highlighted.criterion)
    }

    /// Unchecks them all, by a click.
    public mutating func clear(_ filter: inout SessionFilter) {
        tabs = []
        filter.clear(kind)
        changed = true
    }

    /// A click on a row.
    public mutating func click(_ criterion: SessionCriterion, _ filter: inout SessionFilter) {
        tabs = []
        filter.toggle(criterion)
        changed = true
        if let clicked = rows.firstIndex(where: { $0.criterion == criterion }) { index = clicked }
    }
}

/// The session list's field: what's typed, and what the keys do with it. A filter's name opens the list of its values, which
/// the words after it narrow; any other text is looked for in the sessions.
public struct SessionFilterInput: Sendable, Hashable {
    public private(set) var typed = ""
    /// The filter whose name is typed, its values to check.
    public private(set) var list: SessionFilterList?
    /// The user asked for the text itself: a filter's name in it opens nothing until the field is empty.
    private var asText = false

    /// What the filters offer for a filter: the list's rows change with it.
    public typealias Choices = (SessionFilter) -> SessionFilterChoices

    public init() {}

    public enum Key: Sendable, Hashable, CaseIterable {
        case up, down, tab, shiftTab, enter, escape, deleteBackward
    }

    /// What's left for the window to do after a key.
    public enum Outcome: Sendable, Hashable {
        case done
        /// Moves through the session list.
        case moveRow(Int)
        case openRow
        /// Leaves the field.
        case leave
        /// The key is the text's, or the window's.
        case ignored
    }

    public mutating func type(_ text: String, filter: inout SessionFilter, choices: Choices) {
        typed = text
        if text.allSatisfy(\.isWhitespace) { asText = false }
        guard !asText, let asked = Self.asked(text) else {
            list = nil
            filter.text = text
            return
        }
        filter.text = ""
        if list?.kind == asked.kind {
            if list?.query != asked.query { list?.narrow(asked.query) }
        } else {
            list = SessionFilterList(
                asked.kind, query: asked.query, filter: filter, choices: choices(filter), onChosen: false)
        }
    }

    /// What `key` does now; the text's own keys, and one that has nothing to do, are left to it.
    public mutating func press(_ key: Key, filter: inout SessionFilter, choices: Choices) -> Outcome {
        guard list != nil else { return pressInText(key, filter: &filter, choices: choices) }
        switch key {
        case .up: list?.move(by: -1)
        case .down: list?.move(by: 1)
        case .tab: list?.tab(&filter)
        case .shiftTab: list?.shiftTab(&filter)
        case .enter:
            list?.enter(&filter)
            close()
        case .escape: searchAsText(filter: &filter, choices: choices)
        case .deleteBackward: return .ignored
        }
        return .done
    }

    private mutating func pressInText(_ key: Key, filter: inout SessionFilter, choices: Choices) -> Outcome {
        switch key {
        case .up: return .moveRow(-1)
        case .down: return .moveRow(1)
        case .enter: return .openRow
        case .shiftTab: return .ignored
        case .tab:
            guard let offer = offers(filter: filter, choices: choices).first else { return .ignored }
            take(offer.criterion, filter: &filter)
        case .escape:
            if !typed.isEmpty {
                type("", filter: &filter, choices: choices)
            } else if !filter.criteria.isEmpty {
                filter = SessionFilter()
            } else {
                return .leave
            }
        case .deleteBackward:
            guard typed.isEmpty, !filter.criteria.isEmpty else { return .ignored }
            filter.removeLast()
        }
        return .done
    }

    /// Whether `key` does something here, before it's pressed: iOS registers only those.
    public func takes(_ key: Key, filter: SessionFilter, choices: Choices) -> Bool {
        var (input, filter) = (self, filter)
        return input.press(key, filter: &filter, choices: choices) != .ignored
    }

    /// Looks for the typed text in the sessions, though it names a filter.
    public mutating func searchAsText(filter: inout SessionFilter, choices: Choices) {
        asText = true
        type(typed, filter: &filter, choices: choices)
    }

    /// Checks or unchecks a value of the open list, by a click.
    public mutating func click(_ criterion: SessionCriterion, filter: inout SessionFilter) {
        list?.click(criterion, &filter)
    }

    /// Lets go of every value of `kind`, by a click.
    public mutating func clear(_ kind: SessionCriterion.Kind, filter: inout SessionFilter) {
        if list?.kind == kind { list?.clear(&filter) } else { filter.clear(kind) }
    }

    /// Closes the open list: what's checked stays, the text that opened it goes.
    public mutating func close() {
        typed = ""
        asText = false
        list = nil
    }

    /// Opens the list of `kind`, as its name typed does, on what's chosen in it.
    public mutating func open(_ kind: SessionCriterion.Kind, filter: inout SessionFilter, choices: Choices) {
        typed = kind.name.lowercased()
        asText = false
        filter.text = ""
        list = SessionFilterList(kind, query: "", filter: filter, choices: choices(filter), onChosen: true)
    }

    /// The most values offered for a text.
    static let mostOffers = 4

    /// The values whose names have a word that starts with the text, that would leave something: those that start with it
    /// first.
    public func offers(filter: SessionFilter, choices: Choices) -> [SessionFilterChoices.Choice] {
        let text = typed.trimmingCharacters(in: .whitespaces)
        guard list == nil, !text.isEmpty else { return [] }
        let without = SessionFilter(filter.criteria)
        let offered = choices(without)
        let options: String.CompareOptions = [.caseInsensitive, .diacriticInsensitive, .anchored]
        let ranked = SessionCriterion.Kind.allCases.flatMap(offered.choices).compactMap {
            choice -> (rank: Int, choice: SessionFilterChoices.Choice)? in
            guard choice.count > 0, !without.has(choice.criterion) else { return nil }
            if choice.name.range(of: text, options: options) != nil { return (0, choice) }
            let starts = choice.name.indices.dropFirst().filter { index in
                !choice.name[choice.name.index(before: index)].isLetter && choice.name[index].isLetter
            }
            return starts.contains { choice.name[$0...].range(of: text, options: options) != nil } ? (1, choice) : nil
        }
        return ranked.enumerated().sorted { ($0.element.rank, $0.offset) < ($1.element.rank, $1.offset) }
            .prefix(Self.mostOffers).map(\.element.choice)
    }

    /// Chooses an offered value in place of the text.
    public mutating func take(_ criterion: SessionCriterion, filter: inout SessionFilter) {
        close()
        filter.text = ""
        filter.toggle(criterion)
    }

    /// The fewest letters of a filter's name that open its list.
    private static let fewestLetters = 3

    /// The filter `text` starts with the name of, and the words after it.
    static func asked(_ text: String) -> (kind: SessionCriterion.Kind, query: String)? {
        let words = text.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        guard let first = words.first, first.count >= fewestLetters else { return nil }
        for kind in SessionCriterion.Kind.allCases {
            let name = kind.name.lowercased().split(separator: " ").map(String.init)
            guard let start = name.firstIndex(where: { $0.hasPrefix(first) }) else { continue }
            // "last activity" is all of the name, "last today" isn't.
            let more = zip(words.dropFirst(), name[(start + 1)...]).prefix { typed, own in own.hasPrefix(typed) }.count
            return (kind, words.dropFirst(1 + more).joined(separator: " "))
        }
        guard let kind = SessionCriterion.Kind.allCases.first(where: { $0.alias?.hasPrefix(first) == true })
        else { return nil }
        return (kind, words.dropFirst().joined(separator: " "))
    }
}
