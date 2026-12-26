import Foundation
import Testing

@testable import PitonKit

private struct Refused: Error {}

@MainActor
private func explorer(
    _ mode: Explorer.Mode, files: [String] = [], unstaged: [ChangedFile] = [], staged: [ChangedFile] = []
) -> Explorer {
    Explorer(
        mode: mode,
        source: Explorer.Source(
            files: { CheckoutFiles(root: "/w/app", files: files) },
            changes: { CheckoutChanges(root: "/w/app", unstaged: unstaged, staged: staged) }))
}

/// The files start with folders closed and the first file selected; the arrows move, open, and close.
@MainActor
@Test func theFilesMoveByKeys() async {
    let explorer = explorer(.files, files: ["src/a.rs", "src/b.rs", "readme.md"])
    #expect(explorer.listing == .loading)
    await explorer.load()
    #expect(explorer.listing == .listed(root: "/w/app", truncated: false))
    #expect(explorer.selected?.target == .file(path: "readme.md"))
    explorer.move(by: -1)
    #expect(explorer.selected?.tree.path == "src" && explorer.selected?.target == nil)
    explorer.move(by: -1)
    #expect(explorer.selected?.tree.path == "src", "stops at the top")
    explorer.openFolder()
    explorer.move(by: 2)
    #expect(explorer.selected?.target == .file(path: "src/b.rs"))
    explorer.closeFolder()
    #expect(explorer.selected?.tree.path == "src", "a file's folder")
    explorer.closeFolder()
    #expect(explorer.sections.first?.rows.map(\.tree.path) == ["src", "readme.md"])
}

/// A file changed in both sections is a row in each, with its own stage; folders start open.
@MainActor
@Test func theChangesHaveTwoSections() async {
    let file = ChangedFile(path: "src/a.rs", status: .modified)
    let explorer = explorer(.changes, unstaged: [file], staged: [file])
    await explorer.load()
    #expect(explorer.sections.map(\.section) == [.changes(.unstaged), .changes(.staged)])
    #expect(explorer.selected?.target == .change(file, .unstaged))
    explorer.move(by: 2)
    #expect(explorer.selected?.target == .change(file, .staged))
    // Closing one section's folder leaves the other's.
    explorer.closeFolder()
    explorer.closeFolder()
    #expect(explorer.sections.map(\.rows.count) == [2, 1])
}

/// Each mode keeps its place, and reading again keeps the selection while its file is there.
@MainActor
@Test func eachModeKeepsItsSelection() async {
    let file = ChangedFile(path: "c", status: .untracked)
    let explorer = explorer(.files, files: ["a", "b"], unstaged: [file])
    await explorer.load()
    explorer.move(by: 1)
    explorer.show(.changes)
    #expect(explorer.listing == .loading)
    await explorer.load()
    #expect(explorer.selected?.target == .change(file, .unstaged))
    explorer.show(.files)
    #expect(explorer.selected?.target == .file(path: "b"))
    await explorer.load()
    #expect(explorer.selected?.target == .file(path: "b"))
}

/// An open file is selected in both modes, its closed folders opened: in the files, and in the changes of its diff.
@MainActor
@Test func anOpenFileIsRevealed() async {
    let file = ChangedFile(path: "src/deep/a.rs", status: .modified)
    let explorer = explorer(.changes, files: ["b.rs", "src/deep/a.rs"], unstaged: [file], staged: [file])
    await explorer.load()
    explorer.reveal(InspectedFile(path: file.path, scope: .staged, page: .diff))
    #expect(explorer.selected?.target == .change(file, .staged), "at once in what's read")
    explorer.show(.files)
    await explorer.load()
    #expect(explorer.selected?.target == .file(path: file.path))
    // All of a file's changes are in no one list: the first that has it. One in neither keeps the selection.
    explorer.show(.changes)
    explorer.reveal(InspectedFile(path: file.path, scope: .uncommitted, page: .text))
    #expect(explorer.selected?.target == .change(file, .unstaged))
    explorer.reveal(InspectedFile(path: "b.rs", scope: .uncommitted, page: .text))
    #expect(explorer.selected?.target == .change(file, .unstaged))
    // Moving on before the read is done isn't undone by it.
    explorer.move(by: 100)
    explorer.reveal(InspectedFile(path: file.path, scope: .unstaged, page: .diff))
    explorer.move(by: 100)
    await explorer.load()
    #expect(explorer.selected?.target == .change(file, .staged))
}

/// The files show their changes against the last commit, and a closed folder that it has some.
@MainActor
@Test func theFilesShowTheirStatus() async {
    let explorer = explorer(
        .files, files: ["a", "b", "c", "d", "e", "src/deep/f"],
        unstaged: [
            ChangedFile(path: "b", status: .modified), ChangedFile(path: "c", status: .untracked),
            ChangedFile(path: "e", status: .untracked), ChangedFile(path: "src/deep/f", status: .modified),
            ChangedFile(path: "gone/x", status: .deleted),
        ],
        staged: [
            ChangedFile(path: "a", status: .modified), ChangedFile(path: "b", status: .added),
            ChangedFile(path: "e", status: .deleted),
        ])
    await explorer.load()
    func marks() -> [String: Explorer.Mark] {
        Dictionary(
            uniqueKeysWithValues: explorer.sections[0].rows.compactMap { row in row.mark.map { (row.tree.path, $0) } })
    }
    #expect(
        marks() == [
            "a": .status(.modified), "b": .status(.added), "c": .status(.untracked), "e": .status(.modified),
            "src": .folder,
        ])
    explorer.toggle(Explorer.Row.ID(section: .files, path: "src", folder: true))
    #expect(marks()["src"] == nil && marks()["src/deep"] == .folder, "the closed folder inside has it")
}

/// A search lists the matching files, best first and selected; clearing it is back in the tree at the selected file.
@MainActor
@Test func aSearchListsTheBestMatchesFirst() async {
    let changed = ChangedFile(path: "apps/explorer/Panel.swift", status: .modified)
    let explorer = explorer(
        .files, files: ["apps/explorer/Panel.swift", "apps/panel/Other.swift", "docs/readme.md"], unstaged: [changed])
    await explorer.load()
    explorer.query = "panel"
    await explorer.searching?.value
    #expect(explorer.isSearching)
    #expect(
        explorer.sections[0].rows.map(\.tree.path) == ["apps/explorer/Panel.swift", "apps/panel/Other.swift"],
        "a name before a folder")
    #expect(explorer.sections[0].rows[0].mark == .status(.modified))
    explorer.move(by: 1)
    #expect(explorer.selected?.target == .file(path: "apps/panel/Other.swift"))
    explorer.query = "expl/pan"
    await explorer.searching?.value
    #expect(explorer.selected?.target == .file(path: "apps/explorer/Panel.swift"), "across folders")
    // The other mode searches its own files.
    explorer.show(.changes)
    await explorer.load()
    await explorer.searching?.value
    #expect(explorer.selected?.target == .change(changed, .unstaged))
    explorer.show(.files)
    explorer.query = "zzz"
    await explorer.searching?.value
    #expect(explorer.sections.isEmpty && explorer.isSearching)
    explorer.query = "other"
    await explorer.searching?.value
    explorer.query = ""
    #expect(!explorer.isSearching && explorer.selected?.target == .file(path: "apps/panel/Other.swift"))
}

@Test func aMatchIsMarkedInItsNameAndFolder() {
    let path = "apps/explorer/Panel.swift"
    #expect(Explorer.highlights("pan", path: path) == ([0, 1, 2], []))
    #expect(Explorer.highlights("explorer", path: path) == ([], Array(5...12)))
    let both = Explorer.highlights("explorer/pan", path: path)
    #expect(both.name == [0, 1, 2] && both.folder == Array(5...12))
}

/// In a checkout with more files than a search ranks, a query that matches nearly everything still lists only so many, and the file it names
/// whole is among them, wherever it is.
@Test func aLargeCheckoutsSearchIsBounded() {
    let paths = (0..<4_000).map { "apps/packages/Feature\($0 % 300)/Sources/Views/Component\($0).swift" }
    #expect(Explorer.rank(paths, query: "s")?.count == 200)
    #expect(Explorer.rank(paths, query: "component3999")?.first == paths.last)
}

@MainActor
@Test func aFailedReadSaysWhy() async {
    let explorer = Explorer(
        mode: .files, source: Explorer.Source(files: { throw Refused() }, changes: { throw Refused() }))
    await explorer.load()
    guard case .failed = explorer.listing else {
        Issue.record("not failed: \(explorer.listing)")
        return
    }
}

/// The replies as the daemon writes them.
@Test func fileRepliesDecode() throws {
    func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try JSONDecoder().decode(type, from: Data(json.utf8))
    }
    let changes = try decode(
        CheckoutChanges.self,
        #"{"root": "/w", "unstaged": [{"path": "a", "status": "untracked"}], "staged": [], "truncated": true}"#)
    #expect(changes.unstaged == [ChangedFile(path: "a", status: .untracked)] && changes.truncated)
    let file = try decode(
        FileContentReply<HighlightedCode>.self,
        #"{"path": "a.rs", "content": {"kind": "text", "language": "rust", "shown": {"text": "x\n\n"}, "more": 3}}"#
    )
    #expect(file.content == .text(HighlightedCode(lines: [[CodeRun(text: "x")], []]), more: 3))
    let gone = try decode(
        FileContentReply<CodeDiff>.self,
        #"{"path": "a", "content": {"kind": "unavailable", "reason": "too_large"}}"#)
    #expect(gone.content == .unavailable(.tooLarge))
}
