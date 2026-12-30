import Testing

@testable import PitonKit

@Test func aMatchIsMarkedInItsNameAndFolder() {
    let path = "apps/explorer/Panel.swift"
    #expect(FileSearch.highlights("pan", path: path) == ([0, 1, 2], []))
    #expect(FileSearch.highlights("explorer", path: path) == ([], Array(5...12)))
    let both = FileSearch.highlights("explorer/pan", path: path)
    #expect(both.name == [0, 1, 2] && both.folder == Array(5...12))
}

/// In a checkout with more files than a search ranks, a query that matches nearly everything still lists only so many, and the file it names
/// whole is among them, wherever it is.
@Test func aLargeCheckoutsSearchIsBounded() {
    let paths = (0..<4_000).map { "apps/packages/Feature\($0 % 300)/Sources/Views/Component\($0).swift" }
    #expect(FileSearch.rank(paths, query: "s")?.count == 200)
    #expect(FileSearch.rank(paths, query: "component3999")?.first == paths.last)
}
