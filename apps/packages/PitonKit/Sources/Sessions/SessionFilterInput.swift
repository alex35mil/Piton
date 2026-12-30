import Foundation

/// Values to check with the keys: one filter's, narrowed by what's typed after its name, or those of every filter that a
/// text could mean.
public struct SessionFilterList: Sendable, Hashable {
    public enum Row: Sendable, Hashable, Identifiable {
        case value(SessionFilterChoices.Choice)
        /// Looks for the typed text in the sessions, though it names a filter.
        case search(String)

        /// Its value; the one row that has none is the search.
        public var id: SessionCriterion? {
            switch self {
            case .value(let choice): choice.criterion
            case .search: nil
            }
        }
    }

    /// All its values, as they were when it opened: rows don't move while the user checks them.
    private let all: [SessionFilterChoices.Choice]
    public private(set) var query: String
    private var values: [SessionFilterChoices.Choice] = []
    /// The text whose first word opened it, to look for instead; none where a press opened it.
    fileprivate var text: String?
    /// The row the keys are on.
    public private(set) var index = 0
    /// Whether Tab or a click changed a check since it opened: Enter only closes it then.
    public private(set) var changed = false
    /// The Tabs just pressed, which Shift-Tab takes back.
    private var tabs: [Tab] = []

    /// The row it was on, and the values its filter had before it.
    private struct Tab: Sendable, Hashable {
        let index: Int
        let kind: SessionCriterion.Kind
        let chosen: [SessionCriterion]
    }

    init(_ all: [SessionFilterChoices.Choice], query: String = "", text: String? = nil) {
        self.all = all
        self.query = query
        self.text = text
        narrow(query)
    }

    public var rows: [Row] { values.map(Row.value) + (text.map { [.search($0)] } ?? []) }

    /// Whether it has more values than are found at a glance: a search field helps.
    public var isLong: Bool { all.count > 8 }

    public var highlighted: Row? { rows.indices.contains(index) ? rows[index] : nil }

    /// It starts on the first value that would leave something.
    mutating func narrow(_ query: String) {
        self.query = query
        tabs = []
        values =
            query.isEmpty
            ? all : all.filter { $0.name.range(of: query, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
        index = values.firstIndex { $0.count > 0 } ?? 0
    }

    /// Goes to the first checked value, if there's one.
    mutating func startOnChosen(_ filter: SessionFilter) {
        if let chosen = values.firstIndex(where: { filter.has($0.criterion) }) { index = chosen }
    }

    mutating func move(by offset: Int) {
        tabs = []
        let count = rows.count
        guard count > 0 else { return }
        index = (index + offset + count) % count
    }

    /// Checks or unchecks the value and goes on to the next, past the last to the first: never to the search, which Enter
    /// would take then.
    mutating func tab(_ filter: inout SessionFilter) {
        guard case .value(let choice) = highlighted else { return }
        let kind = choice.criterion.kind
        tabs.append(Tab(index: index, kind: kind, chosen: filter.chosen(kind)))
        filter.toggle(choice.criterion)
        changed = true
        index = (index + 1) % values.count
    }

    /// Takes back the Tab just pressed, then the one before it. With none, it unchecks the row it's on and goes up: it never
    /// checks one.
    mutating func shiftTab(_ filter: inout SessionFilter) {
        if let tab = tabs.popLast() {
            index = tab.index
            filter.set(tab.kind, to: tab.chosen)
            return
        }
        if case .value(let choice) = highlighted, filter.has(choice.criterion) {
            filter.toggle(choice.criterion)
            changed = true
        }
        index = max(index - 1, 0)
    }

    /// Checks the value, unless one was checked or unchecked already: then what's checked is what the user wants.
    func enter(_ filter: inout SessionFilter) {
        guard !changed, case .value(let choice) = highlighted, !filter.has(choice.criterion) else { return }
        filter.toggle(choice.criterion)
    }

    /// Unchecks all of `kind`, by a click.
    mutating func clear(_ kind: SessionCriterion.Kind, _ filter: inout SessionFilter) {
        tabs = []
        filter.clear(kind)
        changed = true
    }

    /// A click on a value.
    mutating func click(_ criterion: SessionCriterion, _ filter: inout SessionFilter) {
        tabs = []
        filter.toggle(criterion)
        changed = true
        if let clicked = values.firstIndex(where: { $0.criterion == criterion }) { index = clicked }
    }
}

/// The session list's field and the dialog it opens: what's typed, the dialog's page, and what the keys do with them. A
/// filter's name opens that filter's page, which the words after it narrow; any other text is looked for in the sessions,
/// and opens the values it could mean, if there are any.
public struct SessionFilterInput: Sendable, Hashable {
    /// What the dialog shows.
    public enum Page: Sendable, Hashable {
        /// Every filter, the keys on one.
        case filters(SessionCriterion.Kind)
        case values(SessionCriterion.Kind, SessionFilterList)
        /// The values of any filter that the text could mean.
        case matches(SessionFilterList)
    }

    public private(set) var typed = ""
    /// The open dialog's page; nil: it's closed.
    public private(set) var page: Page?
    /// The user asked for the text itself: it opens nothing until the field is empty.
    private var asText = false
    /// The text looked for before a filter's name took its place, for when its page closes.
    private var setAside = ""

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
        if text.allSatisfy(\.isWhitespace) {
            asText = false
            setAside = ""
            filter.text = text
            switch page {
            case .filters, nil: break
            case .values, .matches: page = nil
            }
            return
        }
        guard !asText, let asked = Self.asked(text) else {
            setAside = ""
            filter.text = text
            let matches = asText ? [] : Self.matches(text, filter: filter, choices: choices)
            page = matches.isEmpty ? nil : .matches(SessionFilterList(matches))
            return
        }
        if case .values(asked.kind, var list) = page {
            if list.query != asked.query { list.narrow(asked.query) }
            if list.text != nil { list.text = text }
            page = .values(asked.kind, list)
        } else {
            filter.text = ""
            page = .values(
                asked.kind,
                SessionFilterList(choices(filter).choices(asked.kind), query: asked.query, text: text))
        }
    }

    /// What `key` does now; the text's own keys, and one that has nothing to do, are left to it.
    public mutating func press(_ key: Key, filter: inout SessionFilter, choices: Choices) -> Outcome {
        switch page {
        case nil: return pressInText(key, filter: &filter)
        case .filters(let kind): return press(key, on: kind, filter: &filter, choices: choices)
        case .values(let kind, var list):
            switch key {
            case .up, .down, .tab, .shiftTab:
                list.press(key, &filter)
                page = .values(kind, list)
            case .enter:
                if case .search = list.highlighted {
                    searchAsText(filter: &filter)
                } else {
                    list.enter(&filter)
                    close(filter: &filter)
                }
            case .escape: back(filter: &filter)
            case .deleteBackward: return .ignored
            }
        case .matches(var list):
            switch key {
            case .up, .down, .tab, .shiftTab:
                list.press(key, &filter)
                page = .matches(list)
                // Its values were meant, not the text.
                if list.changed { filter.text = "" }
            case .enter:
                list.enter(&filter)
                close(filter: &filter)
            case .escape: dismiss(filter: &filter)
            case .deleteBackward: return .ignored
            }
        }
        return .done
    }

    /// A key on the page of every filter, on `kind`.
    private mutating func press(
        _ key: Key, on kind: SessionCriterion.Kind, filter: inout SessionFilter, choices: Choices
    ) -> Outcome {
        let kinds = SessionCriterion.Kind.allCases
        let index = kinds.firstIndex(of: kind) ?? 0
        switch key {
        case .up: page = .filters(kinds[(index + kinds.count - 1) % kinds.count])
        case .down: page = .filters(kinds[(index + 1) % kinds.count])
        case .enter: open(kind, filter: &filter, choices: choices)
        // Nothing to check here; the caret stays.
        case .tab, .shiftTab: break
        case .escape: dismiss(filter: &filter)
        case .deleteBackward: return pressInText(key, filter: &filter)
        }
        return .done
    }

    private mutating func pressInText(_ key: Key, filter: inout SessionFilter) -> Outcome {
        switch key {
        case .up: return .moveRow(-1)
        case .down: return .moveRow(1)
        case .enter: return .openRow
        case .tab, .shiftTab: return .ignored
        case .escape:
            if !typed.isEmpty {
                close(filter: &filter)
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
    public mutating func searchAsText(filter: inout SessionFilter) {
        page = nil
        asText = true
        setAside = ""
        filter.text = typed
    }

    /// Checks or unchecks a value of the page, by a click.
    public mutating func click(_ criterion: SessionCriterion, filter: inout SessionFilter) {
        switch page {
        case .values(let kind, var list):
            list.click(criterion, &filter)
            page = .values(kind, list)
        case .matches(var list):
            list.click(criterion, &filter)
            page = .matches(list)
            filter.text = ""
        case .filters, nil: break
        }
    }

    /// Lets go of every value of `kind`, by a click.
    public mutating func clear(_ kind: SessionCriterion.Kind, filter: inout SessionFilter) {
        if case .values(kind, var list) = page {
            list.clear(kind, &filter)
            page = .values(kind, list)
        } else {
            filter.clear(kind)
        }
    }

    /// Opens the dialog on every filter. What's typed stays looked for.
    public mutating func openFilters(filter: inout SessionFilter) {
        switch page {
        case .values: back(filter: &filter)
        case .matches(let list):
            if list.changed { close(filter: &filter) }
            page = .filters(Self.first)
        case .filters, nil: page = .filters(Self.first)
        }
    }

    /// Opens the page of `kind`, on what's chosen in it. Its name is in the field, as if it was typed, for words that narrow it.
    public mutating func open(_ kind: SessionCriterion.Kind, filter: inout SessionFilter, choices: Choices) {
        switch page {
        case .values: break
        case .filters, .matches, nil: setAside = filter.text
        }
        typed = kind.name.lowercased() + " "
        asText = false
        var list = SessionFilterList(choices(filter).choices(kind))
        list.startOnChosen(filter)
        page = .values(kind, list)
    }

    /// From a filter's page to all of them. The filter's name goes from the field.
    public mutating func back(filter: inout SessionFilter) {
        guard case .values(let kind, _) = page else { return }
        close(filter: &filter)
        page = .filters(kind)
    }

    /// Closes the dialog without its keys: a filter's name goes from the field, and a text stays looked for, unless one of its
    /// values was checked instead.
    public mutating func dismiss(filter: inout SessionFilter) {
        switch page {
        case nil: break
        case .values: close(filter: &filter)
        case .matches(let list) where list.changed: close(filter: &filter)
        case .matches, .filters:
            page = nil
            asText = !typed.isEmpty
        }
    }

    /// Closes the dialog and empties the field, but for the text looked for before a filter's name.
    private mutating func close(filter: inout SessionFilter) {
        page = nil
        typed = setAside
        filter.text = setAside
        asText = !setAside.isEmpty
        setAside = ""
    }

    /// The filter the first page starts on.
    private static let first = SessionCriterion.Kind.project

    /// The fewest letters that open the values they could mean.
    private static let fewestToMatch = 2

    /// The values whose names have a word that starts with the text, that would leave something and aren't chosen: those that
    /// start with it first.
    private static func matches(
        _ text: String, filter: SessionFilter, choices: Choices
    ) -> [SessionFilterChoices.Choice] {
        let text = text.trimmingCharacters(in: .whitespaces)
        guard text.count >= fewestToMatch else { return [] }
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
            .map(\.element.choice)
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

extension SessionFilterList {
    /// A key that moves through it or checks a value; the page has the others.
    fileprivate mutating func press(_ key: SessionFilterInput.Key, _ filter: inout SessionFilter) {
        switch key {
        case .up: move(by: -1)
        case .down: move(by: 1)
        case .tab: tab(&filter)
        case .shiftTab: shiftTab(&filter)
        case .enter, .escape, .deleteBackward: break
        }
    }
}
