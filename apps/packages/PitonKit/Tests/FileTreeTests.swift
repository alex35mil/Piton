import Testing

@testable import PitonKit

private func outline(_ tree: FileTree, open: Set<String>) -> [String] {
    tree.rows { open.contains($0) }.map { row in
        let mark =
            switch row.kind {
            case .folder(let open): open ? "v" : ">"
            case .file: "-"
            }
        return String(repeating: " ", count: row.depth) + mark + row.name
    }
}

/// Folders before files, each by name as the Finder orders them; a closed folder hides what's in it.
@Test func aFileTreeOrdersFoldersFirst() {
    let tree = FileTree(["b.txt", "src/z/deep.rs", "src/file10.rs", "src/file2.rs", "Docs/a.md", "a.txt"])
    #expect(outline(tree, open: []) == [">Docs", ">src", "-a.txt", "-b.txt"])
    #expect(
        outline(tree, open: ["src"]) == [">Docs", "vsrc", " >z", " -file2.rs", " -file10.rs", "-a.txt", "-b.txt"])
}

@Test func aFileTreesRowsKnowTheirPlace() {
    let rows = FileTree(["src/z/deep.rs"]).rows { _ in true }
    #expect(rows.map(\.path) == ["src", "src/z", "src/z/deep.rs"])
    #expect(rows.map(\.parent) == [nil, "src", "src/z"])
    #expect(FileTree([]).rows { _ in true }.isEmpty)
}
