import Testing

@testable import PitonKit

private func line(_ text: String, _ number: Int?, _ change: CodeLine.Change = .none) -> CodeRow {
    .line(CodeLine(runs: [CodeRun(text: text)], number: number.map { .one($0) }, change: change))
}

/// Removed lines sit beside added ones, the shorter side filled; each side has its own numbers and the same height.
@Test func aChangesSidesLineUp() throws {
    let side = { (lines: [String]) in
        CodeDiff.Side(code: HighlightedCode(lines: lines.map { [CodeRun(text: $0)] }))
    }
    let diff = try #require(
        CodeDiff(
            blocks: [
                .same(old: 1, new: 1, lines: 1), .changed(old: 2, removed: 2, new: 2, added: 1),
                .same(old: 4, new: 3, lines: 1), .changed(old: 5, removed: 0, new: 4, added: 1), .gap(lines: 9),
            ], old: side(["b", "c"]), new: side(["a", "B", "d", "e"])))
    let sides = SideBySide(CodeRow.change(diff, more: 2))
    #expect(
        sides.old == [
            line("a", 1), line("b", 2, .removed), line("c", 3, .removed), line("d", 4), .blank, .gap(lines: 9),
            .omitted(lines: 2),
        ])
    #expect(
        sides.new == [
            line("a", 1), line("B", 2, .added), .blank, line("d", 3), line("e", 4, .added), .gap(lines: 9),
            .omitted(lines: 2),
        ])
}
