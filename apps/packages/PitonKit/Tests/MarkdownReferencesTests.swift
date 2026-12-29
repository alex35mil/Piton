import Foundation
import Testing

@testable import PitonKit

private let login = Reference.file(path: "src/__auth__/login.rs")
private let written = WrittenReference(written: "[file: src/__auth__/login.rs]", reference: login)

/// The inline text's runs: a reference as its label and what a copy gives for it.
private func runs(_ block: MarkdownBlock?) -> [String] {
    guard case .paragraph(let text)? = block else { return [] }
    return text.runs.map { run in
        let string = String(text[run.range].characters)
        return run[MarkdownReferenceAttribute.self].map { "<\(string)|\($0.written)>" } ?? string
    }
}

@Test func aSentMessagesReferencesAreRunsOfTheirOwn() {
    let document = MarkdownDocument(
        "Fix **\(written.written)** and\n\(written.written)\(written.written)", references: [written])
    let chip = "<__auth__/login.rs|\(written.written)>"
    #expect(runs(document.blocks.first).filter { $0.contains("login") } == [chip, chip, chip])
    #expect(runs(document.blocks.first).first == "Fix ")
}

@Test func inCodeAReferenceStaysAsWritten() {
    let text = "Run `cat \(written.written)`:\n\n```\n\(written.written)\n```"
    let document = MarkdownDocument(text, references: [written])
    #expect(runs(document.blocks.first) == ["Run ", "cat \(written.written)", ":"])
    #expect(document.blocks.last == .code(MarkdownCode(language: nil, code: written.written, closed: true)))
}

@Test func aMessageNotSentYetShowsItsReferencesToo() {
    let message = MessageText([.text("Not src/__auth__/login.rs, but "), .reference(login)])
    let shown = runs(MarkdownDocument(message).blocks.first)
    #expect(shown.last == "<__auth__/login.rs|src/__auth__/login.rs>")
    #expect(shown.count(where: { $0.hasPrefix("<") }) == 1, "the same path typed is text")
}

/// The same place in two texts can stand for two references.
@Test func anotherReferenceIsNotTheOneBefore() {
    let other = WrittenReference(written: "[file: b/c.rs]", reference: .file(path: "b/c.rs"))
    let before = MarkdownDocument("see [file: src/__auth__/login.rs]", references: [written])
    let after = MarkdownDocument("see [file: b/c.rs]", references: [other], reusing: before)
    #expect(runs(after.blocks.first).last == "<b/c.rs|[file: b/c.rs]>")
}
