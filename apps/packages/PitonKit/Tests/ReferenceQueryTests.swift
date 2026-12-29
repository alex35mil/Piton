import Testing

@testable import PitonKit

@Test func aReferenceIsAnAtAndWhatFollowsItAtAWordsStart() {
    for (text, typed) in [
        ("@", ""), ("see @qu", "qu"), ("a\n@src/qu", "src/qu"), ("(@a", "a"), ("\"@a", "a"),
        ("@node_modules/@types", "node_modules/@types"),
        ("me@host", nil), ("see @a ", nil), ("", nil), ("see", nil), ("a/@b", nil),
    ] {
        #expect(ReferenceQuery(before: text)?.text == typed, "\(text)")
    }
}

private func titles(_ typed: String, in choices: ReferenceChoices) throws -> [String] {
    try #require(ReferenceQuery(before: typed)?.matches(in: choices)).map(\.title)
}

@Test func filesMatchByNameAndPathBestFirst() throws {
    let files = ReferenceChoices(
        files: ["README.md", "cli/src/queue.rs", "cli/src/session/mod.rs", "docs/queues/old.md"], agents: [])
    let queue = try #require(ReferenceQuery(before: "@queue")?.matches(in: files))
    #expect(queue.map(\.title) == ["queue.rs", "old.md"])
    #expect(queue[0].detail == .path("cli/src") && queue[0].kind == "File")
    #expect(queue[0].completion == MessageText([.reference(.file(path: "cli/src/queue.rs"))]))
    #expect(String(queue[0].matched.map { queue[0].title[$0] }) == "queue")
    #expect(try titles("@session/mod", in: files) == ["mod.rs"])
    #expect(try titles("@", in: files) == ["README.md", "queue.rs", "mod.rs", "old.md"])
}

private let project = ListedAgent(address: .chat(1), kind: .projectChat, name: "kiddo's agent", state: .stopped)
private let offline = ListedAgent(
    address: .chat(4), kind: .parentChat, name: "Offline",
    item: SessionItem(id: "9", reference: "#9", title: "Offline"),
    state: .idle)
private let login = ListedAgent(
    address: .session(87), kind: .session, name: "#12 Queue logins",
    item: SessionItem(id: "12", reference: "#12", title: "Queue logins"), worker: "brave-otter", state: .working)
private let choices = ReferenceChoices(files: ["queue.rs", "src/line.rs"], agents: [project, offline, login])

/// The user's choice: what runs, the files, then what's stopped.
@Test func withNothingTypedWhatRunsIsBeforeTheFiles() throws {
    #expect(
        try titles("@", in: choices) == ["Offline", "#12 Queue logins", "queue.rs", "line.rs", "kiddo's agent"])
}

@Test func filesAndAgentsAreRankedTogether() throws {
    #expect(try titles("@queue", in: choices) == ["#12 Queue logins", "queue.rs"], "as good: the agent first")
    #expect(try titles("@line", in: choices).first == "line.rs", "a whole word before letters inside one")
    let same = ReferenceChoices(
        files: ["queue"], agents: [ListedAgent(address: .session(2), kind: .thread, name: "queue", state: .stopped)])
    #expect(
        try #require(ReferenceQuery(before: "@queue")?.matches(in: same)).map(\.kind) == ["Thread", "File"])
}

@Test func anAgentIsFoundByItsItemAndWorker() throws {
    #expect(try titles("@#9", in: choices) == ["Offline"])
    #expect(try titles("@otter", in: choices) == ["#12 Queue logins"])
    let rows = try #require(ReferenceQuery(before: "@o")?.matches(in: choices))
    let row = { (title: String) in rows.first { $0.title == title } }
    #expect(row("Offline")?.detail == .prose("Idle · #9") && row("Offline")?.kind == "Chat")
    let session = try #require(row("#12 Queue logins"))
    #expect(session.detail == .prose("Working · brave-otter") && session.kind == "Session")
    #expect(session.completion == MessageText([.reference(.agent(.session(87), name: "#12 Queue logins"))]))
}
