import Testing

@testable import PitonKit

/// Lines 1 to 40, with 20 changed.
private func diff() throws -> CodeDiff {
    let side = { (lines: [String]) in
        CodeDiff.Side(code: HighlightedCode(lines: lines.map { [CodeRun(text: $0)] }))
    }
    return try #require(
        CodeDiff(
            blocks: [
                .same(old: 1, new: 1, lines: 19), .changed(old: 20, removed: 1, new: 20, added: 1),
                .same(old: 21, new: 21, lines: 20),
            ],
            old: side(["20"]),
            new: side((1...19).map(String.init) + ["twenty"] + (21...40).map(String.init))))
}

/// The rows as a patch writes them.
private func patch(_ diff: CodeDiff, _ folding: DiffFolding) -> [String] {
    CodeRow.change(diff, more: 0, folding: folding).map { row in
        switch row {
        case .line(let line):
            switch line.change {
            case .none: " \(row.text ?? "")"
            case .removed: "-\(row.text ?? "")"
            case .added: "+\(row.text ?? "")"
            }
        case .gap(let lines, let fold): "~\(lines)@\(fold ?? 0)"
        case .omitted, .blank: "?"
        }
    }
}

@Test func aDiffOpensWithThreeLinesAroundAChange() throws {
    #expect(
        patch(try diff(), DiffFolding()) == [
            "~16@1", " 17", " 18", " 19", "-20", "+twenty", " 21", " 22", " 23", "~17@21",
        ])
}

/// It shrinks back to how the diff opened, never to the changed lines alone.
@Test func contextGrowsAndShrinksByAStep() throws {
    let diff = try diff()
    var folding = DiffFolding()
    folding.showMore()
    #expect(patch(diff, folding).first == "~11@1" && folding.context == 8)
    folding.showMore()
    folding.showMore()
    folding.showMore()
    #expect(!folding.folds(diff) && patch(diff, folding).count == 41, "all of it")
    for _ in 0..<4 {
        #expect(folding.canShowLess)
        folding.showLess()
    }
    #expect(folding == DiffFolding() && !folding.canShowLess)
    folding.showLess()
    #expect(folding == DiffFolding())
}

/// One fold opens whole and keeps its name at any context; fewer lines closes it.
@Test func aFoldOpensAlone() throws {
    let diff = try diff()
    var folding = DiffFolding()
    folding.open(21)
    #expect(patch(diff, folding).first == "~16@1" && patch(diff, folding).last == " 40")
    #expect(folding.canShowLess, "to close it")
    folding.showLess()
    #expect(folding == DiffFolding())
}
