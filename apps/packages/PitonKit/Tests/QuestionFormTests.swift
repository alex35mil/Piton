import Foundation
import Testing

@testable import PitonKit

// Questions as the daemon writes them (`questions_fixture` in cli/src/session/view.rs), filled in as a card does.

private func fixture(_ name: String) throws -> Data {
    let url = try #require(Bundle.module.url(forResource: name, withExtension: nil, subdirectory: "Fixtures"))
    return try Data(contentsOf: url)
}

private func question(_ title: String) throws -> Question {
    let questions = try JSONDecoder().decode([Question].self, from: fixture("questions.json"))
    return try #require(questions.first { $0.title == title })
}

private func offered(_ kind: QuestionAnswer.Kind, in question: Question) throws -> Question.Offered {
    try #require(question.answers.first { $0.id == kind })
}

@Test func aChoiceIsAnsweredOnceItsMade() throws {
    let pick = try question("Pick one")
    let send = try offered(.send, in: pick)
    var form = QuestionForm(pick)
    #expect(form.answer(send) == nil, "nothing is chosen yet")
    form.set("value", .picked(.option("1")))
    #expect(form.answer(send) == QuestionAnswer(.send, fields: ["value": .picked(.option("1"))]))
    #expect(form.answer(try offered(.dismiss, in: pick)) == QuestionAnswer(.dismiss))
}

@Test func whatPiAsksKeepsItsTextAndLink() throws {
    let confirm = try question("Delete it?")
    #expect(confirm.notes.map(\.text) == ["3 files"])
    #expect(confirm.answers.map(\.id) == [.yes, .no, .dismiss])
    let signIn = try question("Sign in")
    #expect(signIn.link == "https://example.com/start")
    var form = QuestionForm(signIn)
    form.set("value", .text("http://127.0.0.1/"))
    let pasted = QuestionAnswer(.send, fields: ["value": .text("http://127.0.0.1/")])
    #expect(form.answer(try offered(.send, in: signIn)) == pasted)
}

@Test func aChangeNamesItsFileAndWarns() throws {
    let write = try question("Write `config.toml`?")
    guard case .changes(let files)? = write.subject else { throw UnknownVariant(kind: "subject", value: "") }
    #expect(files.map(\.path) == ["/w/.piton/config.toml"] && files.map(\.language) == ["toml"])
    #expect(files[0].notes.map(\.tone) == [.warning])
    #expect(write.answers.map(\.offer) == [.once(losesWork: false), .deny(reason: true)])
    let denied = QuestionForm(write).answer(try offered(.deny, in: write), reason: "later")
    #expect(denied == QuestionAnswer(.deny, reason: "later"))
}

@Test func aSaveNamesEachFileWithItsOwnNotes() throws {
    let save = try question("Save this setup?")
    guard case .changes(let files)? = save.subject else { throw UnknownVariant(kind: "subject", value: "") }
    #expect(files.map(\.path) == ["/w/.piton/config.local.toml", "/w/.gitignore"])
    #expect(files.map(\.notes.count) == [1, 0])
    let rows = OpenQuestion(save).rows
    #expect(rows.map(\.label) == ["Save", "Deny", "Deny with a reason…", "Open full diffs"])
}

/// A form opens filled in: what its options reveal shows and is part of the answer only while they're chosen.
@Test func aFormShowsAndSendsWhatItsOptionsReveal() throws {
    let setup = try question("Use this setup?")
    let send = try offered(.send, in: setup)
    #expect(
        setup.subject == .toolCall(tool: "merge", server: "github", arguments: ["number": "896"]))
    var form = QuestionForm(setup)
    #expect(form.title == "Create this setup?", "the chosen option's")
    #expect(form.visible(setup.fields).map(\.id) == ["project", "visible", "labels", "rules", "statuses"])
    let opened = try #require(form.answer(send))
    #expect(opened.fields["visible"] == .picked(.option("added")))
    #expect(opened.fields["labels"] == .chosen(["kind"]))
    #expect(opened.fields["statuses"] == .settings(["done": .option("d"), "review": .own("Looking")]))

    form.set("project", .picked(.own("Mine")))
    #expect(form.title == "Use this setup?")
    let own = try #require(form.answer(send))
    #expect(own.fields["project"] == .picked(.own("Mine")) && own.fields["visible"] == nil)
    form.set("project", .picked(.own(" ")))
    #expect(form.answer(send) == nil, "an empty answer isn't one")
}

/// "Always" shows the entry as it will be saved: with the pattern as it's edited, where the command runs, and the place.
@Test func alwaysShowsTheEntryItSaves() throws {
    let snapshot = try JSONDecoder().decode(Incoming.self, from: fixture("snapshot.json"))
    guard case .snapshot(let shown) = snapshot, let command = shown.state?.question else {
        Issue.record("no question")
        return
    }
    let always = try offered(.always, in: command)
    guard case .always(let fields) = always.offer else {
        Issue.record("not always")
        return
    }
    var form = QuestionForm(command)
    form.set("runtime", .picked(.option("host")))
    form.set("pattern", .text(#"echo "hi" *"#))
    #expect(form.title.contains("on the host"))
    #expect(form.details.flatMap(\.lines).contains("PATH"), "the host side's variables")
    let saves = try #require(form.saves(fields))
    #expect(saves.file == "/Users/me/Projects/app/.piton/config.local.toml")
    #expect(saves.entry == "[[sandbox.commands]]\nmatch = \"bash(echo \\\"hi\\\" *)\"\nruntime = \"host\"")
    form.set("scope", .picked(.option("global")))
    #expect(form.saves(fields)?.file == "/Users/me/.config/piton/config.toml")
    #expect(form.answer(always)?.fields.keys.sorted() == ["pattern", "runtime", "scope"])
    form.set("pattern", .text(" "))
    #expect(form.answer(always) == nil)
    let once = try #require(form.answer(try offered(.once, in: command)))
    #expect(once.fields == ["runtime": .picked(.option("host"))], "what only always asks stays out")
}
