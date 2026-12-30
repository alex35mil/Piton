import Testing

@testable import PitonKit

@Test func aQuoteKeepsTheTextsLines() {
    #expect(Quote([.text("one\ntwo\n\nfour")])?.markdown == "> one\n> two\n>\n> four")
    #expect(Quote([.text("\n  \none \n\n")])?.markdown == "> one ", "no empty lines around it")
    #expect(Quote([.text("  indented")])?.markdown == ">   indented")
    #expect(Quote([]) == nil)
    #expect(Quote([.text(" \n\n")]) == nil)
}

@Test func codeInAQuoteStaysCode() {
    #expect(Quote([.text("Run "), .inlineCode("mise run"), .text(" now")])?.markdown == "> Run `mise run` now")
    #expect(Quote([.inlineCode("a `b` c")])?.markdown == "> ``a `b` c``")
    #expect(Quote([.inlineCode("`b`")])?.markdown == "> `` `b` ``")
    #expect(
        Quote([.text("Then:\n"), .code("let a = 1\n\nlet b = 2", language: "swift"), .text("Done")])?.markdown
            == "> Then:\n> ```swift\n> let a = 1\n>\n> let b = 2\n> ```\n> Done")
    #expect(
        Quote([.text("half a line"), .code("x", language: nil)])?.markdown == "> half a line\n> ```\n> x\n> ```",
        "a fence starts its own line")
    #expect(
        Quote([.code("```sh\nls\n```", language: "md")])?.markdown == "> ````md\n> ```sh\n> ls\n> ```\n> ````")
}

/// Read back, a quote is one quote, its code a block with its language.
@Test func aQuoteReadsBackAsOne() throws {
    let quote = try #require(Quote([.text("Then:\n"), .code("a\n\n# b", language: "sh")]))
    let document = MarkdownDocument(quote.markdown + "\n\nWhy?", streaming: false, breaks: .hard)
    guard case .quote(let inside)? = document.blocks.first, document.blocks.count == 2 else {
        Issue.record("\(document.blocks)")
        return
    }
    #expect(inside.last == .code(MarkdownCode(language: "sh", code: "a\n\n# b", closed: true)))
}
