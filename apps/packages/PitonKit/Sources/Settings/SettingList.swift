import Foundation

/// A list the files replace whole: its rows as the host shows them, and each change as the whole new list, in the file's
/// order. The two differ for a list shown by name (folders), whose file keeps the order it was written in.
public struct SettingList: Equatable, Sendable {
    /// One shown item.
    public struct Row: Equatable, Sendable, Identifiable {
        /// Its place in the file's list.
        public let place: Int
        public let text: String
        /// Which of the items with this text it is, in the file's order: a list may repeat one.
        let copy: Int

        /// The same wherever the item stands in the list, so moving it, or changing another one, keeps its row.
        public var id: String { "\(copy).\(text)" }
    }

    /// The items as the file has them.
    public let items: [String]
    /// The items as shown.
    public let rows: [Row]
    /// Whether the order in the file means something, so the rows can be put in another: not for a list shown by name.
    public let isOrdered: Bool

    public init(_ setting: Setting) {
        let items = setting.value.array?.compactMap(\.string) ?? []
        self.items = items
        isOrdered = setting.sorted == nil
        var copies: [String: Int] = [:]
        let listed = items.enumerated().map { place, text in
            let copy = copies[text, default: 0]
            copies[text] = copy + 1
            return Row(place: place, text: text, copy: copy)
        }
        rows = setting.sorted?.compactMap { listed.indices.contains($0) ? listed[$0] : nil } ?? listed
    }

    /// The list with `row` changed to `text`; nil when there's no text.
    public func replacing(_ row: Row, with text: String) -> [String]? {
        let text = text.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return nil }
        var list = items
        list[row.place] = text
        return list
    }

    public func removing(_ row: Row) -> [String] {
        var list = items
        list.remove(at: row.place)
        return list
    }

    /// The list with its rows in the order of `ids`; nil when that's the list it is, as when two copies of one item trade
    /// places.
    public func ordering(_ ids: [String]) -> [String]? {
        let list = ids.compactMap { id in rows.first { $0.id == id }?.text }
        guard isOrdered, list.count == items.count, list != items else { return nil }
        return list
    }

    /// The list with `text` at its end, wherever it's then shown.
    public func adding(_ text: String) -> [String] { items + [text] }
}
