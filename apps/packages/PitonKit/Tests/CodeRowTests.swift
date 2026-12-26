import Foundation
import Testing

@testable import PitonKit

private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
    try JSONDecoder().decode(type, from: Data(json.utf8))
}

/// Code and a diff as the daemon writes them (`code.json`): every meaning in its order, marks on both sides.
private struct CodeFixture: Decodable {
    let meanings: [String]
    let code: HighlightedCode
    let diff: CodeDiff
}

private func codeFixture() throws -> CodeFixture {
    let url = try #require(Bundle.module.url(forResource: "code.json", withExtension: nil, subdirectory: "Fixtures"))
    return try JSONDecoder().decode(CodeFixture.self, from: Data(contentsOf: url))
}

@Test func decodesHighlightedCode() throws {
    let fixture = try codeFixture()
    #expect(fixture.meanings == CodeMeaning.allCases.map(\.rawValue))
    #expect(
        fixture.code.lines == [
            CodeMeaning.allCases.map { CodeRun(text: $0.rawValue, meaning: $0) }, [], [CodeRun(text: "plain é👋")],
        ])
    let plain = try decode(HighlightedCode.self, #"{"language": "rust", "text": "main = 1\n\n"}"#)
    #expect(plain == HighlightedCode(language: "rust", lines: [[CodeRun(text: "main = 1")], []]))
    #expect(try decode(HighlightedCode.self, #"{"text": ""}"#).lines.isEmpty)
}

/// Runs that don't cover the text's lines exactly are refused, never drawn as other text.
@Test func runsThatDontFitTheTextAreRefused() throws {
    func code(_ text: String, _ runs: [UInt8]) throws -> HighlightedCode {
        try decode(HighlightedCode.self, #"{"text": "\#(text)", "runs": "\#(Data(runs).base64EncodedString())"}"#)
    }
    #expect(try code(#"ab\n"#, [2, 0, 1]).lines == [[CodeRun(text: "ab", meaning: .keyword)]])
    let refused: [(String, [UInt8])] = [
        (#"ab\n"#, [1, 0, 1]), (#"ab\n"#, [3, 0, 1]), (#"ab\n"#, [2, 0]), (#"ab\n"#, [2, 0, 99]),
        (#"ab\n"#, [0, 0, 1, 2, 0, 1]), (#"ab\n"#, [2, 0, 1, 1, 0, 1]), ("ab", [2, 0, 1]),
    ]
    for (text, runs) in refused {
        #expect(throws: DecodingError.self, "\(text) \(runs)") { try code(text, runs) }
    }
}

@Test func linesAreNumberedWhenAsked() {
    let code = HighlightedCode(lines: [[CodeRun(text: "a")], [CodeRun(text: "b")]])
    #expect(
        CodeRow.lines(code, numbered: true) == [
            .line(CodeLine(runs: [CodeRun(text: "a")], number: .one(1), change: .none)),
            .line(CodeLine(runs: [CodeRun(text: "b")], number: .one(2), change: .none)),
        ])
    #expect(CodeRow.lines(code).allSatisfy { if case .line(let l) = $0 { l.number == nil } else { false } })
}

/// A whole file's diff: each line with its old and new numbers, gaps kept.
@Test func aFilesDiffKeepsNumbersAndGaps() throws {
    let review = try decode(
        FileDiff.self,
        #"""
        {"path": "/w/a.rs", "language": "rust", "diff": {
            "kind": "files",
            "blocks": [
                {"kind": "gap", "lines": 4}, {"kind": "same", "old": 5, "new": 5, "lines": 1},
                {"kind": "changed", "old": 6, "removed": 1, "new": 6, "added": 1}
            ],
            "old": {"code": {"text": "a\n"}}, "new": {"code": {"text": "// c\nb\n", "runs": "BAALAQAA"}}
        }}
        """#)
    #expect(review.path == "/w/a.rs")
    #expect(review.language == "rust")
    #expect(
        CodeRow.diff(review.diff) == [
            .gap(lines: 4),
            .line(
                CodeLine(runs: [CodeRun(text: "// c", meaning: .comment)], number: .pair(old: 5, new: 5), change: .none)
            ),
            .line(CodeLine(runs: [CodeRun(text: "a")], number: .pair(old: 6, new: nil), change: .removed)),
            .line(CodeLine(runs: [CodeRun(text: "b")], number: .pair(old: nil, new: 6), change: .added)),
        ])
}

/// The daemon's diff: the parts that differ stay with their lines, through both layouts.
@Test func aDiffKeepsItsMarks() throws {
    let diff = try codeFixture().diff
    #expect(diff.hasChanges)
    let rows = CodeRow.change(diff, more: 0)
    let line = { (text: String, number: CodeLine.Number, change: CodeLine.Change, parts: [Range<Int>]) in
        CodeRow.line(CodeLine(runs: [CodeRun(text: text)], number: number, change: change, changedParts: parts))
    }
    #expect(
        rows == [
            .gap(lines: 2), line("c", .pair(old: 3, new: 3), .none, []),
            line("let x = 1;", .pair(old: 4, new: nil), .removed, [8..<9]),
            line("let x = 2;", .pair(old: nil, new: 4), .added, [8..<9]),
            line("let y = 3;", .pair(old: nil, new: 5), .added, []), line("d", .pair(old: 5, new: 6), .none, []),
        ])
    let sides = SideBySide(rows)
    #expect(sides.old[2] == line("let x = 1;", .one(4), .removed, [8..<9]))
    #expect(sides.new[2] == line("let x = 2;", .one(4), .added, [8..<9]))
}

/// Blocks that don't cover the lines, and marks that aren't on one, are refused.
@Test func aDiffThatDoesntAddUpIsRefused() throws {
    func diff(added: Int, marks: [UInt32]) throws -> CodeDiff {
        let bytes = Data(marks.flatMap { mark in (0..<4).map { UInt8(mark >> (8 * $0) & 0xFF) } })
        return try decode(
            CodeDiff.self,
            #"""
            {"blocks": [{"kind": "changed", "old": 1, "removed": 0, "new": 1, "added": \#(added)}],
             "old": {"code": {"text": ""}},
             "new": {"code": {"text": "ab\n"}, "marks": "\#(bytes.base64EncodedString())"}}
            """#)
    }
    #expect(try diff(added: 1, marks: [0, 1, 2]).new.marks == [0: [1..<2]])
    #expect(throws: DecodingError.self) { try diff(added: 2, marks: []) }
    #expect(throws: DecodingError.self) { try diff(added: 1, marks: [1, 0, 1]) }
    #expect(throws: DecodingError.self) { try diff(added: 1, marks: [0, 2, 1]) }
    #expect(throws: DecodingError.self) { try diff(added: 1, marks: [0, 1]) }
}

/// Each replacement's own text: its removed lines, then its added ones, unnumbered, hunks apart.
@Test func aHunksDiffListsEachReplacement() throws {
    let review = try decode(
        FileDiff.self,
        #"""
        {"path": "/x", "diff": {"kind": "hunks", "hunks": [
            {"removed": {"text": "a\n"}, "added": {"text": "b\n"}},
            {"removed": {"text": ""}, "added": {"text": "c\n"}}
        ]}}
        """#)
    #expect(review.language == nil)
    #expect(
        CodeRow.diff(review.diff) == [
            .line(CodeLine(runs: [CodeRun(text: "a")], number: nil, change: .removed)),
            .line(CodeLine(runs: [CodeRun(text: "b")], number: nil, change: .added)),
            .gap(lines: 0),
            .line(CodeLine(runs: [CodeRun(text: "c")], number: nil, change: .added)),
        ])
}

/// The core marks a review in the session state; any other dialog has none.
@Test func dialogsCarryTheCoresReview() throws {
    let review = try decode(
        Dialog.self,
        #"{"id": "d1", "method": "select", "title": "{}", "options": ["Accept", "Reject"], "review": {"path": "/r/c.toml", "language": "toml"}}"#
    )
    #expect(review.review == FileReview(path: "/r/c.toml", language: "toml"))
    let plain = try decode(Dialog.self, #"{"id": "d2", "method": "select", "title": "Allow?", "options": ["Allow"]}"#)
    #expect(plain.review == nil)
}

@Test func codeRequestsEncode() {
    #expect(
        Request.codeHighlight(language: "rs", code: "x").json(id: "1")
            == .object([
                "id": .string("1"), "type": .string("code.highlight"), "language": .string("rs"), "code": .string("x"),
            ])
    )
    #expect(
        Request.codeHighlight(language: nil, code: "x").json(id: "2")
            == .object(["id": .string("2"), "type": .string("code.highlight"), "code": .string("x")]))
    #expect(
        Request.sessionFileReview(7, dialog: "d1").json(id: "3")
            == .object([
                "id": .string("3"), "type": .string("session.file_review"), "session": .integer(7),
                "dialog": .string("d1"),
            ]))
}
