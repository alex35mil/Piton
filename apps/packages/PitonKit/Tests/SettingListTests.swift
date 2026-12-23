import Foundation
import Testing

@testable import PitonKit

private func list(_ items: [String], sorted: [Int]?) -> SettingList {
    SettingList(
        Setting(
            key: "projects.favorites", scope: .host, value: .array(items.map(JSON.string)),
            location: .file(placement: .shared),
            valueType: .textList, applies: .live, editable: true,
            place: SettingPlace(section: .sessions, subsection: "Projects", advanced: false), title: "Favorites",
            description: nil, warning: nil, sorted: sorted))
}

/// A list shown by name changes the item in its own place: the file's order is never rewritten as shown.
@Test func aSortedListKeepsTheFilesOrder() {
    let folders = list(["~/web", "~/zoo", "~/api"], sorted: [2, 0, 1])
    #expect(folders.rows.map(\.text) == ["~/api", "~/web", "~/zoo"])
    #expect(folders.replacing(folders.rows[0], with: " ~/app ") == ["~/web", "~/zoo", "~/app"])
    #expect(folders.replacing(folders.rows[0], with: "  ") == nil)
    #expect(folders.removing(folders.rows[1]) == ["~/zoo", "~/api"])
    #expect(!folders.isOrdered && folders.ordering(folders.rows.map(\.id)) == nil, "never written as shown")
    #expect(folders.adding("~/bar") == ["~/web", "~/zoo", "~/api", "~/bar"])
}

/// A list whose order means something is shown as the file has it, and a repeated item is changed where it stands.
@Test func anOrderedListIsShownAsListed() {
    let arguments = list(["-v", "x", "-v"], sorted: nil)
    #expect(arguments.rows.map(\.text) == ["-v", "x", "-v"])
    #expect(Set(arguments.rows.map(\.id)).count == 3)
    // An item keeps its row wherever it stands.
    let moved = list(["x", "-v", "-v"], sorted: nil)
    #expect(moved.rows[0].id == arguments.rows[1].id && Set(moved.rows.map(\.id)) == Set(arguments.rows.map(\.id)))
    let ids = arguments.rows.map(\.id)
    #expect(arguments.isOrdered && arguments.ordering([ids[1], ids[0], ids[2]]) == ["x", "-v", "-v"])
    #expect(arguments.ordering([ids[2], ids[1], ids[0]]) == nil, "two copies trading places is the same list")
    #expect(arguments.ordering([ids[1], ids[0]]) == nil, "a list that changed meanwhile")
    #expect(arguments.removing(arguments.rows[2]) == ["-v", "x"])
    #expect(arguments.replacing(arguments.rows[0], with: "-q") == ["-q", "x", "-v"])
}
