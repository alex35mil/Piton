import Testing

@testable import PitonKit

private func line(_ text: String) -> CodeRow {
    .line(CodeLine(runs: [CodeRun(text: text)], number: nil, change: .none))
}

/// Lines 10 high and folds 18, with 2 after each row but the last.
@Test func rowsSitWhereTheirKindsSay() {
    let map = CodeRowMap(
        [line("a"), .gap(lines: 3), line("b"), .blank, .omitted(lines: 1)], line: 10, fold: 18, spacing: 2)
    #expect((0...5).map(map.top(of:)) == [0, 12, 32, 44, 56, 76])
    #expect(map.height == 74)
    #expect([-5, 0, 11.9, 12, 31, 32, 55, 56, 900].map(map.row(at:)) == [0, 0, 0, 1, 1, 2, 3, 4, 4])
    #expect(map.rows(from: 13, to: 33) == 1..<3)
    #expect(map.rows(from: -20, to: 0).isEmpty && map.rows(from: 76, to: 90).isEmpty)
    let empty = CodeRowMap([], line: 10, fold: 18, spacing: 2)
    #expect(empty.height == 0 && empty.row(at: 0) == nil && empty.rows(from: 0, to: 50).isEmpty)
}

@Test func aCopyHasOnlyTheCode() {
    let rows = [line("one"), .gap(lines: 4), line("two 👋"), .blank, line(""), line("three")]
    let at = { (row: Int, offset: Int) in CodePosition(row: row, offset: offset) }
    #expect(CodeSelection.all(rows).text(in: rows) == "one\ntwo 👋\n\nthree")
    #expect(CodeSelection(at(5, 2), at(2, 4)).text(in: rows) == "👋\n\nth", "dragged upward")
    #expect(CodeSelection(at(0, 1), at(0, 2)).text(in: rows) == "n")
    #expect(CodeSelection.row(2, in: rows).text(in: rows) == "two 👋")
    #expect(CodeSelection.row(5, in: rows).text(in: rows) == "three")
}

@Test func aSelectionsPartOfARow() {
    let selection = CodeSelection(CodePosition(row: 1, offset: 2), CodePosition(row: 3, offset: 0))
    #expect(selection.part(of: 0, length: 5) == nil)
    #expect(selection.part(of: 1, length: 5)?.range == 2..<5 && selection.part(of: 1, length: 5)?.toEnd == true)
    #expect(selection.part(of: 2, length: 0)?.toEnd == true, "an empty line shows as selected")
    #expect(selection.part(of: 3, length: 5) == nil)
}

@Test func aDoubleClickTakesAWord() {
    let rows = [line("let max_size = f(x)  // 👋é"), .gap(lines: 1)]
    func word(_ offset: Int) -> String {
        CodeSelection.word(at: CodePosition(row: 0, offset: offset), in: rows).text(in: rows)
    }
    #expect(word(0) == "let" && word(6) == "max_size" && word(13) == "=" && word(16) == "(")
    #expect(word(20) == "  " && word(24) == "👋" && word(99) == "é")
    #expect(CodeSelection.word(at: CodePosition(row: 1, offset: 0), in: rows).isEmpty)
}
