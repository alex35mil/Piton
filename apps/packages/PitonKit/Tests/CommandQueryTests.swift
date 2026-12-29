import Testing

@testable import PitonKit

private let commands = [
    PromptCommand(name: "context", description: "Show\n  context usage", kind: .command),
    PromptCommand(name: "review", kind: .prompt),
    PromptCommand(name: "task", kind: .skill),
    PromptCommand(name: "skill:review", kind: .skill),
]

@Test func aCommandIsASlashAndAWordAtTheMessagesStart() {
    #expect(CommandQuery(before: "/")?.name == "")
    #expect(CommandQuery(before: "/ta")?.name == "ta")
    for text in ["", "ta", " /ta", "see /ta", "/task ", "/task fix", "/ta\n"] {
        #expect(CommandQuery(before: text) == nil, "\(text)")
    }
}

@Test func commandsMatchByNameBestFirst() throws {
    func names(_ typed: String) throws -> [String] {
        try #require(CommandQuery(before: typed)).matches(in: commands).map(\.title)
    }
    #expect(try names("/") == ["/context", "/review", "/task", "/skill:review"])
    #expect(try names("/re") == ["/review", "/skill:review"])
    #expect(try names("/skill:") == ["/skill:review"])
    #expect(try names("/usr/bin") == [])
    let row = try #require(CommandQuery(before: "/con")?.matches(in: commands).first)
    #expect(row.detail == .prose("Show context usage") && row.kind == "Command")
    #expect(String(row.matched.map { row.title[$0] }) == "con")
}

@Test func theSelectionStopsAtTheEnds() throws {
    #expect(SuggestionList([]) == nil)
    var list = try #require(CommandQuery(before: "/re").flatMap { SuggestionList($0.matches(in: commands)) })
    list.move(by: -1)
    #expect(list.selected.title == "/review")
    list.move(by: 1)
    list.move(by: 1)
    #expect(list.selected.title == "/skill:review")
}
