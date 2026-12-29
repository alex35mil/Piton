import Testing

@testable import PitonKit

@Test func aFileIsAnAtAndWhatFollowsItAtAWordsStart() {
    for (text, typed) in [
        ("@", ""), ("see @qu", "qu"), ("a\n@src/qu", "src/qu"), ("(@a", "a"), ("\"@a", "a"),
        ("@node_modules/@types", "node_modules/@types"),
        ("me@host", nil), ("see @a ", nil), ("", nil), ("see", nil), ("a/@b", nil),
    ] {
        #expect(FileQuery(before: text)?.text == typed, "\(text)")
    }
}

@Test func filesMatchByNameAndPathBestFirst() throws {
    let files = ["README.md", "cli/src/queue.rs", "cli/src/session/mod.rs", "docs/queues/old.md"]
    let queue = try #require(FileQuery(before: "@queue")?.matches(in: files))
    #expect(queue.map(\.id) == ["cli/src/queue.rs", "docs/queues/old.md"])
    #expect(queue[0].title == "queue.rs" && queue[0].detail == .path("cli/src"))
    #expect(String(queue[0].matched.map { queue[0].title[$0] }) == "queue")
    #expect(FileQuery(before: "@session/mod")?.matches(in: files)?.map(\.id) == ["cli/src/session/mod.rs"])
    let all = try #require(FileQuery(before: "@")?.matches(in: files))
    #expect(all.map(\.id) == files && all[0].detail == nil)
}
