import Foundation
import Testing

@testable import PitonKit

private let login = Reference.file(path: "src/auth/login.rs")

@Test func aMessageTravelsAsItsParts() throws {
    let message = MessageText([.text("Fix "), .reference(login), .text(""), .text(" n"), .text("ow")])
    #expect(message.parts == [.text("Fix "), .reference(login), .text(" now")])
    let wire = #"[{"text":"Fix "},{"reference":{"kind":"file","path":"src/auth/login.rs"}},{"text":" now"}]"#
    #expect(try JSONDecoder().decode(MessageText.self, from: Data(wire.utf8)) == message)
    #expect(try message.json.decode(MessageText.self) == message)
    #expect(try JSONDecoder().decode(MessageText.self, from: JSONEncoder().encode(message)) == message)
}

@Test func aReferenceIsNamedByItsFolderAndName() {
    #expect(login.label == "auth/login.rs" && login.target == "src/auth/login.rs")
    #expect(Reference.file(path: "README.md").label == "README.md")
    let message = MessageText([.text("\nFix "), .reference(login), .text("\nthen rest")])
    #expect(message.firstLine == "Fix auth/login.rs")
    #expect(message.plain == "\nFix src/auth/login.rs\nthen rest")
}

/// The core cuts it at the same character: Find matches what a chip shows.
@Test func aLongNameIsCutInItsLabel() {
    let agent = { Reference.agent(.chat(4), name: $0) }
    #expect(agent("Fix login").label == "Fix login")
    #expect(agent(String(repeating: "é", count: 32)).label == String(repeating: "é", count: 32))
    let start = String(repeating: "x", count: 31)
    #expect(agent(start + " and more").label == start + "…" && agent(start + " and more").target == start + " and more")
}

@Test func aPasteTravelsAsItsText() throws {
    let wire =
        #"[{"reference":{"kind":"paste","text":"a\nb","content":{"kind":"code","language":"rust"}}},{"text":" now"}]"#
    let message = try JSONDecoder().decode(MessageText.self, from: Data(wire.utf8))
    guard case .reference(.paste(let paste))? = message.parts.first else { return #expect(Bool(false)) }
    #expect(paste.text == "a\nb" && paste.content == .code(language: "rust"))
    // The core works the content out itself, so it's neither sent nor a difference.
    #expect(message == MessageText([.reference(.paste(Paste(text: "a\nb"))), .text(" now")]))
    let sent = #"[{"reference":{"kind":"paste","text":"a\nb"}},{"text":" now"}]"#
    #expect(try message.json == JSONDecoder().decode(JSON.self, from: Data(sent.utf8)))
    #expect(try JSONDecoder().decode(MessageText.self, from: JSONEncoder().encode(message)) == message)
    #expect(message.plain == "a\nb now")
}

@Test func aPasteIsLongByItsLinesOrItsCharacters() {
    for ending in ["\n", "\r\n"] {
        func lines(_ count: Int) -> String { Array(repeating: "a", count: count).joined(separator: ending) }
        #expect(Paste(long: lines(10)) == nil && Paste(long: lines(10) + ending) == nil)
        #expect(Paste(long: lines(11))?.label == "Pasted 11 lines")
        #expect(Paste(long: lines(1_200) + ending)?.label == "Pasted 1,200 lines")
    }
    #expect(Paste(long: String(repeating: "é", count: 1_000)) == nil)
    #expect(Paste(long: String(repeating: "é", count: 1_001))?.label == "Pasted 1,001 characters")
}

@Test func aReferenceIsNeverBlankAndEndsAreTrimmedAroundIt() {
    #expect(MessageText(" \n").isBlank && !MessageText(" ").isEmpty && MessageText("").isEmpty)
    let message = MessageText([.text("  "), .reference(login), .text(" \n")])
    #expect(!message.isBlank && message.trimmed == MessageText([.reference(login)]))
}
