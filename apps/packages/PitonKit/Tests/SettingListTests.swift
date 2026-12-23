import Foundation
import Testing

@testable import PitonKit

private func list(_ items: [String], sorted: [Int]?) -> SettingList {
    SettingList(
        Setting(
            key: "projects.favorites", scope: .host, value: .array(items.map(JSON.string)),
            location: .file(placement: .shared),
            valueType: .textList, applies: .live,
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
    #expect(folders.adding("~/bar") == ["~/web", "~/zoo", "~/api", "~/bar"])
}

/// A repeated item is changed where it stands, and each copy has its own row.
@Test func aRepeatedItemIsChangedWhereItStands() {
    let folders = list(["~/a", "~/b", "~/a"], sorted: [0, 2, 1])
    #expect(folders.rows.map(\.text) == ["~/a", "~/a", "~/b"])
    #expect(Set(folders.rows.map(\.id)).count == 3)
    #expect(folders.removing(folders.rows[1]) == ["~/a", "~/b"])
    #expect(folders.replacing(folders.rows[1], with: "~/c") == ["~/a", "~/b", "~/c"])
}
