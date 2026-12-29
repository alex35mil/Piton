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

/// A paste is a block between the texts around it, and all in it is its own: Markdown, a reference the message has too.
@Test func aPasteIsABlockOfItsOwn() {
    let text = "# not a title\r\n\(written.written)\r\n```\r\n"
    let block = "````text pasted\n\(text)\n````"
    func document(_ content: Paste.Content?) -> MarkdownDocument {
        let paste = WrittenReference(written: block, reference: .paste(Paste(text: text, content: content)))
        return MarkdownDocument(
            "- in \(written.written):\n\(block)\n**thanks**", references: [written, paste])
    }
    let shown = "# not a title\n\(written.written)\n```"
    let blocks = document(.text).blocks
    #expect(blocks.count == 3)
    #expect(blocks[1] == .code(MarkdownCode(language: nil, code: shown, closed: true, kind: .text)))
    #expect(runs(blocks[2]) == ["thanks"])
    guard case .list(let list) = blocks[0] else { return #expect(Bool(false)) }
    let item = runs(list.items.first?.blocks.first)
    #expect(item.contains("<__auth__/login.rs|\(written.written)>"))
    #expect(
        document(.code(language: "rust")).blocks[1] == .code(MarkdownCode(language: "rust", code: shown, closed: true)))
    #expect(document(.code(language: nil)).blocks[1] == .code(MarkdownCode(language: nil, code: shown, closed: true)))

    let pending = MarkdownDocument(MessageText([.text("see"), .reference(.paste(Paste(text: text))), .text("ok")]))
    #expect(pending.blocks.count == 3 && pending.blocks[1] == blocks[1])
}

/// The same place in two texts can stand for two references.
@Test func anotherReferenceIsNotTheOneBefore() {
    let other = WrittenReference(written: "[file: b/c.rs]", reference: .file(path: "b/c.rs"))
    let before = MarkdownDocument("see [file: src/__auth__/login.rs]", references: [written])
    let after = MarkdownDocument("see [file: b/c.rs]", references: [other], reusing: before)
    #expect(runs(after.blocks.first).last == "<b/c.rs|[file: b/c.rs]>")
}
