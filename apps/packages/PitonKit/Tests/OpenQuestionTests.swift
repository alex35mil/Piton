import Foundation
import Testing

@testable import PitonKit

// Questions as the daemon writes them (`questions_fixture` and the snapshot in cli/src/session/view.rs), answered row by
// row as a card does.

private func fixture(_ name: String) throws -> Data {
    let url = try #require(Bundle.module.url(forResource: name, withExtension: nil, subdirectory: "Fixtures"))
    return try Data(contentsOf: url)
}

private func question(_ title: String) throws -> Question {
    let questions = try JSONDecoder().decode([Question].self, from: fixture("questions.json"))
    return try #require(questions.first { $0.title == title })
}

/// The agent's rerun: a command, with where it runs, every answer, and lists on the host side.
private func command() throws -> Question {
    guard case .snapshot(let shown) = try JSONDecoder().decode(Incoming.self, from: fixture("snapshot.json")) else {
        throw Unexpected()
    }
    return try #require(shown.state?.question)
}

private struct Unexpected: Error {}

private func made(_ json: String) throws -> Question {
    try JSONDecoder().decode(Question.self, from: Data(json.utf8))
}

extension OpenQuestion {
    fileprivate var labels: [String] { rows.map(\.label) }

    fileprivate func id(_ label: String) throws -> Row.ID {
        try #require(rows.first { $0.label == label }?.id, "no \(label) in \(labels)")
    }

    fileprivate mutating func choose(_ label: String) throws -> Outcome { choose(try id(label)) }
}

/// An approval is a list: its first answer is selected, and ↩ chooses it.
@Test func anApprovalOpensOnItsFirstAnswer() throws {
    var open = OpenQuestion(try command())
    #expect(open.arrangement == .list)
    #expect(open.labels.first == "Run in" && open.labels.contains("Deny"))
    #expect(open.highlightedRow?.label == "Allow once")
    #expect(open.numbered.first?.label == "Allow once", "a field has no number")
    #expect(open.submit() == .answer(QuestionAnswer(.once, fields: ["runtime": .picked(.option("sandbox"))])))
    #expect(try OpenQuestion(question("Write `config.toml`?")).highlightedRow?.label == "Write")
}

@Test func theKeysMoveAroundTheRows() throws {
    var open = OpenQuestion(try command())
    open.move(by: -1)
    #expect(open.highlightedRow?.label == "Run in")
    #expect(open.submit() == .stays, "↩ on a field answers nothing")
    #expect(open.highlightedRow?.label == "Allow once", "it goes on to the first answer")
    open.move(by: -1)
    open.move(by: -1)
    #expect(open.highlightedRow?.id == open.rows.last?.id, "around the end")
}

/// The switch flips from any row, which stays selected, and moves to either side on its own row.
@Test func whereACommandRunsIsASwitch() throws {
    var open = OpenQuestion(try command())
    open.flipSwitch()
    #expect(open.form.picked("runtime") == .option("host"))
    #expect(open.highlightedRow?.label == "Allow once")
    open.flipSwitch()
    #expect(open.form.picked("runtime") == .option("sandbox"))
    open.move(by: -1)
    #expect(!open.canGoSideways(-1), "it stops at its ends")
    #expect(open.goSideways(1) == .stays)
    #expect(open.form.picked("runtime") == .option("host"))
    #expect(open.title.contains("on the host"))
    #expect(open.toggleRow() == .stays)
    #expect(open.form.picked("runtime") == .option("sandbox"))
}

/// → opens the list or step a row has, ← leaves it; neither answers anything.
@Test func theArrowsGoIntoAStepAndBack() throws {
    var open = OpenQuestion(try command())
    #expect(!open.canGoSideways(1), "Allow once opens nothing")
    #expect(!open.canToggle, "Space never answers")
    open.highlight(try open.id("Always allow…"))
    #expect(open.goSideways(1) == .stays)
    #expect(open.step == .always)
    #expect(open.goSideways(-1) == .stays)
    #expect(open.step == nil && open.highlightedRow?.label == "Always allow…")
}

@Test func alwaysAllowIsAStepThatShowsWhatItSaves() throws {
    var open = OpenQuestion(try command())
    #expect(try open.choose("Always allow…") == .stays)
    #expect(open.step == .always)
    #expect(open.isTyping, "the pattern's field")
    let saves = try #require(open.saves)
    #expect(saves.entry.contains("[[sandbox.commands]]"))
    let pattern = try #require(open.highlighted)
    open.setText(pattern, "  ")
    #expect(open.submit() == .stays, "an empty pattern isn't one")
    #expect(open.highlighted == pattern)
    open.setText(pattern, "git push *")
    #expect(!open.takesNewline, "a pattern is one line")
    guard case .answer(let answer) = open.submit() else {
        Issue.record("not an answer")
        return
    }
    #expect(answer.kind == .always && answer.fields["pattern"] == .text("git push *"))
    #expect(open.back() == true)
    #expect(open.highlightedRow?.label == "Always allow…")
    #expect(open.back() == false, "nothing to go back to")
}

/// Denying is two answers: at once, which stops the run, or with a reason, which the agent goes on with.
@Test func denyingIsTwoAnswers() throws {
    var open = OpenQuestion(try command())
    #expect(open.labels.suffix(2) == ["Deny", "Deny with a reason…"])
    #expect(open.rows.suffix(2).allSatisfy { $0.description != nil }, "each says what the run does")
    #expect(try open.choose("Deny") == .answer(QuestionAnswer(.deny)))
    #expect(try open.choose("Deny with a reason…") == .stays)
    #expect(open.title == "Why not?")
    #expect(open.highlighted == .reason && open.isTyping && open.takesNewline)
    #expect(open.submitRow == .tellAgent)
    #expect(open.submit() == .stays, "there's nothing to tell yet")
    #expect(open.highlighted == .reason)
    open.setText(.reason, "I'll push it\n")
    #expect(open.submit() == .answer(QuestionAnswer(.deny, reason: "I'll push it")))
}

@Test func aChangeOpensInFull() throws {
    var write = OpenQuestion(try question("Write `config.toml`?"))
    #expect(write.labels.first == "Write" && write.labels.last == "Open full diff")
    #expect(try write.choose("Open full diff") == .showChange)
}

/// A blocked process's "Not now": nothing waits on it, so there's no run to stop and nothing to explain.
@Test func aDenialThatTakesNoReasonAnswersAtOnce() throws {
    var notice = OpenQuestion(
        try made(
            """
            {"id": "n", "class": "notice", "title": "The sandbox blocked pi. Allow it?", "asker": {"kind": "piton"},
             "waiting": 0, "answers": [{"label": "Allow until the end of this turn", "answer": "until_settled"},
                {"label": "Not now", "answer": "deny", "reason": false}]}
            """))
    #expect(notice.highlightedRow?.label == "Allow until the end of this turn")
    #expect(notice.refusalRow == .answer(.deny))
    #expect(try notice.choose("Not now") == .answer(QuestionAnswer(.deny)))
}

/// A question that's one choice is answered by choosing, and opens on the recommended option when there is one.
@Test func oneChoiceIsAnsweredByChoosing() throws {
    var plain = OpenQuestion(try question("Pick one"))
    #expect(plain.labels == ["alpha", "beta", "Dismiss"])
    #expect(plain.highlightedRow?.label == "alpha", "none is recommended: the first")
    #expect(try plain.choose("beta") == .answer(QuestionAnswer(.send, fields: ["value": .picked(.option("1"))])))

    let asked = try made(
        """
        {"id": "a", "class": "input", "title": "Which first?", "asker": {"kind": "agent"}, "waiting": 0,
         "fields": [{"id": "f", "label": "", "kind": "choice", "own": true, "options": [
            {"id": "x", "label": "X", "recommended": false}, {"id": "y", "label": "Y", "recommended": true}]}],
         "answers": [{"label": "Send", "answer": "send"}, {"label": "Skip", "answer": "dismiss"}]}
        """)
    var open = OpenQuestion(asked)
    #expect(open.labels == ["X", "Y", "Something else…", "Skip"])
    #expect(open.highlightedRow?.label == "Y")
    #expect(try open.choose("Something else…") == .stays)
    #expect(open.isTyping)
    #expect(open.submit() == .stays, "nothing typed")
    open.setText(try #require(open.highlighted), " Z ")
    #expect(open.submit() == .answer(QuestionAnswer(.send, fields: ["f": .picked(.own("Z"))])))
}

/// ↩ sends a text, of one line or several; only one of several lines can be broken.
@Test func aTextIsSent() throws {
    for multiline in [false, true] {
        var open = OpenQuestion(
            try made(
                """
                {"id": "t", "class": "input", "title": "Notes", "asker": {"kind": "extension"}, "waiting": 0,
                 "fields": [{"id": "value", "label": "", "kind": "text", "value": "a", "multiline": \(multiline),
                    "required": false}],
                 "answers": [{"label": "Send", "answer": "send"}, {"label": "Dismiss", "answer": "dismiss"}]}
                """))
        #expect(open.arrangement == .form(.sends) && open.isTyping)
        #expect(open.takesNewline == multiline)
        #expect(open.numbered.isEmpty)
        open.move(by: 1)
        #expect(open.isTyping, "the buttons aren't rows to move to")
        #expect(open.refusalRow == .answer(.dismiss))
        #expect(open.submit() == .answer(QuestionAnswer(.send, fields: ["value": .text("a")])))
    }
}

/// Space ticks a box, and ↩ sends from any of them.
@Test func boxesAreTickedAndTheFormSent() throws {
    var open = OpenQuestion(
        try made(
            """
            {"id": "c", "class": "input", "title": "Which?", "asker": {"kind": "agent"}, "waiting": 0,
             "fields": [{"id": "f", "label": "", "kind": "choices", "chosen": ["x"], "options": [
                {"id": "x", "label": "X", "recommended": false}, {"id": "y", "label": "Y", "recommended": false}]}],
             "answers": [{"label": "Send", "answer": "send"}, {"label": "Skip", "answer": "dismiss"}]}
            """))
    #expect(open.highlightedRow?.label == "X")
    open.move(by: 1)
    #expect(open.toggleRow() == .stays)
    #expect(open.form.chosen("f") == ["x", "y"])
    let both = QuestionAnswer(.send, fields: ["f": .chosen(["x", "y"])])
    #expect(open.submit() == .answer(both))
    #expect(open.send() == .answer(both), "⌘↩ sends every form")
}

/// In a form with a field that opens a step, ↩ chooses the field the keys are on and never sends; ⌘↩ sends from any.
@Test func returnGoesIntoAStepAndCommandReturnSends() throws {
    var open = OpenQuestion(
        try made(
            """
            {"id": "n", "class": "input", "title": "Set up", "asker": {"kind": "agent"}, "waiting": 0,
             "fields": [
                {"id": "name", "label": "Name", "kind": "text", "value": "a", "multiline": false, "required": true},
                {"id": "tags", "label": "Tags", "kind": "choices", "chosen": [], "options": [
                    {"id": "x", "label": "X", "recommended": false}]},
                {"id": "size", "label": "Size", "kind": "choice", "own": true, "chosen": {"option": "s"}, "options": [
                    {"id": "s", "label": "S", "recommended": false}, {"id": "m", "label": "M", "recommended": false}]}],
             "answers": [{"label": "Send", "answer": "send"}, {"label": "Skip", "answer": "dismiss"}]}
            """))
    #expect(open.arrangement == .form(.choosesRow))
    #expect(open.sendRow == .answer(.send) && open.submitRow == nil)
    #expect(open.isTyping && open.submit() == .stays)
    #expect(open.highlightedRow?.label == "X", "on from the text")
    #expect(open.submit() == .stays)
    #expect(open.form.chosen("tags") == ["x"])
    open.move(by: 1)
    #expect(open.submit() == .stays)
    #expect(open.step == .options(.init("size")))
    #expect(open.sendRow == nil && open.send() == .stays, "nothing to send in a list")
    _ = try open.choose("M")
    #expect(open.step == nil && open.highlightedRow?.label == "Size")
    let answer = QuestionAnswer(
        .send, fields: ["name": .text("a"), "tags": .chosen(["x"]), "size": .picked(.option("m"))])
    #expect(open.send() == .answer(answer))
    open.move(by: 1)
    #expect(open.isTyping && open.send() == .answer(answer), "from a text too")
}

/// A box that reveals a field with a step: ↩ never sends, before the box is ticked and after.
@Test func aRevealedStepCountsFromTheStart() throws {
    var open = OpenQuestion(
        try made(
            """
            {"id": "r", "class": "input", "title": "Labels", "asker": {"kind": "agent"}, "waiting": 0,
             "fields": [{"id": "f", "label": "", "kind": "choices", "chosen": [], "options": [
                {"id": "x", "label": "X", "recommended": false, "reveals": {"fields": [
                    {"id": "names", "label": "", "kind": "settings", "settings": [
                        {"id": "done", "label": "Done", "own": false, "chosen": {"option": "d"},
                         "options": [{"id": "d", "label": "Done", "recommended": false}]}]}]}}]}],
             "answers": [{"label": "Send", "answer": "send"}]}
            """))
    #expect(open.arrangement == .form(.choosesRow))
    #expect(open.submit() == .stays, "it ticks the box")
    #expect(open.arrangement == .form(.choosesRow))
    open.move(by: 1)
    #expect(open.highlightedRow?.label == "Done")
    #expect(open.submit() == .stays && open.step != nil, "into its step")
    #expect(open.back() == true)
    guard case .answer = open.send() else {
        Issue.record("not an answer")
        return
    }
}

/// A short choice becomes a switch once it's answered; ↩ doesn't come to send then.
@Test func answeringEveryChoiceKeepsReturnFromSending() throws {
    let choice = { (id: String) in
        """
        {"id": "\(id)", "label": "\(id)", "kind": "choice", "own": false, "options": [
            {"id": "y", "label": "Yes", "recommended": false}, {"id": "n", "label": "No", "recommended": false}]}
        """
    }
    var open = OpenQuestion(
        try made(
            """
            {"id": "s", "class": "input", "title": "Two", "asker": {"kind": "agent"}, "waiting": 0,
             "fields": [\(choice("A")), \(choice("B"))],
             "answers": [{"label": "Send", "answer": "send"}]}
            """))
    for label in ["A", "B"] {
        #expect(open.highlightedRow?.label == label)
        #expect(open.submit() == .stays && open.step != nil)
        #expect(open.submit() == .stays && open.step == nil)
        if label == "A" { open.move(by: 1) }
    }
    #expect(open.form.picked("B") == .option("y"))
    #expect(open.submit() == .stays, "it flips the switch")
    #expect(open.form.picked("B") == .option("n"))
    #expect(
        open.send()
            == .answer(QuestionAnswer(.send, fields: ["A": .picked(.option("y")), "B": .picked(.option("n"))])))
}

/// A sign-in opens on its page: ↩ opens it and goes on to what's pasted back, which ↩ sends.
@Test func aLinkIsOpenedFirst() throws {
    var open = OpenQuestion(try question("Sign in"))
    #expect(open.highlighted == .link && open.submitRow == .link)
    #expect(open.submit() == .open("https://example.com/start"))
    #expect(open.isTyping && open.submitRow == .answer(.send))
    open.setText(.field("value"), "http://127.0.0.1/")
    let pasted = QuestionAnswer(.send, fields: ["value": .text("http://127.0.0.1/")])
    #expect(open.submit() == .answer(pasted))
    open.move(by: -1)
    #expect(open.highlighted == .link)
    #expect(open.submitRow == .link)
    #expect(open.send() == .answer(pasted), "⌘↩ does")
    #expect(open.submit() == .open("https://example.com/start"), "↩ on the page never sends")
    open.move(by: -1)
    #expect(open.toggleRow() == .open("https://example.com/start"), "Space opens it too")
}

/// A page with nothing to bring back from it: ↩ opens it, then says it's done.
@Test func aPageAloneIsOpenedThenDone() throws {
    var open = OpenQuestion(
        try made(
            """
            {"id": "l", "class": "input", "title": "Set the default status", "asker": {"kind": "extension"},
             "waiting": 0, "link": "https://example.com/settings",
             "answers": [{"label": "Done", "answer": "send"}, {"label": "Skip", "answer": "dismiss"}]}
            """))
    #expect(open.highlighted == .link)
    #expect(open.submit() == .open("https://example.com/settings"))
    #expect(open.highlighted == .answer(.send), "on to Done")
    open.move(by: -1)
    #expect(open.submit() == .open("https://example.com/settings"), "↩ on the page opens it again")
    #expect(open.submit() == .answer(QuestionAnswer(.send)))
}

/// A form's rows have their values; choosing one opens its options and comes back to it.
@Test func aFormIsRowsWithValues() throws {
    var open = OpenQuestion(try question("Use this setup?"))
    #expect(open.highlightedRow?.id == open.stops.first?.id, "its first field")
    #expect(open.rows.first { $0.label == "Project" }?.control == .value("New: Piton"))
    #expect(open.rows.first { $0.label == "In review" }?.control == .value("Looking"))
    #expect(open.rows.first { $0.label == "Kind of work" }?.control == .check(true))
    #expect(open.rows.first { $0.label == "Kind of work" }?.heading == "Labels")
    _ = try open.choose("Gate")
    #expect(open.form.chosen("labels") == ["kind", "gate"])

    #expect(try open.choose("Project") == .stays)
    #expect(open.title == "Project")
    #expect(open.highlightedRow?.label == "New: Piton", "the chosen one")
    #expect(open.arrangement == .list)
    _ = try open.choose("Roadmap")
    #expect(open.step == nil)
    #expect(open.highlightedRow?.label == "Project")
    #expect(!open.labels.contains("Visible to"), "what the other option showed is gone")

    _ = try open.choose("Project")
    _ = try open.choose("Something else…")
    open.setText(try #require(open.highlighted), "Mine")
    _ = open.submit()
    #expect(open.step == nil, "back on the form, past the options")
    #expect(open.rows.first { $0.label == "Project" }?.control == .value("Mine"))

    _ = try open.choose("In review")
    #expect(open.labels == ["Something else…"])
    #expect(open.back() == true)
    guard case .answer(let answer) = open.send() else {
        Issue.record("not an answer")
        return
    }
    #expect(answer.fields["project"] == .picked(.own("Mine")))
}

/// What's missing is selected instead of being sent, and its options open when it already was.
@Test func anUnfinishedFormShowsWhatsMissing() throws {
    let setup = try made(
        """
        {"id": "s", "class": "input", "title": "Match statuses", "asker": {"kind": "extension"}, "waiting": 0,
         "fields": [{"id": "statuses", "label": "", "kind": "settings", "settings": [
            {"id": "done", "label": "Done", "own": false, "chosen": {"option": "d"},
             "options": [{"id": "d", "label": "Done", "recommended": false}]},
            {"id": "review", "label": "In review", "own": false,
             "options": [{"id": "r", "label": "Review", "recommended": false}]}]}],
         "answers": [{"label": "Continue", "answer": "send"}, {"label": "Later", "answer": "dismiss"}]}
        """)
    var open = OpenQuestion(setup)
    #expect(open.highlightedRow?.label == "Done")
    #expect(open.send() == .stays)
    #expect(open.step == nil && open.highlightedRow?.label == "In review")
    #expect(open.highlightedRow?.control == .value(nil))
    #expect(open.send() == .stays)
    #expect(open.labels == ["Review"])
    #expect(open.submit() == .stays)
    #expect(open.step == nil)
    guard case .answer = open.send() else {
        Issue.record("not an answer")
        return
    }
}

/// What a yes approves can't be folded; the rest is folded until asked for.
@Test func whatAYesApprovesIsAlwaysShown() throws {
    let asked = try made(
        """
        {"id": "w", "class": "approval", "title": "Delete?", "asker": {"kind": "agent"}, "waiting": 0,
         "details": [{"title": "What would be lost", "lines": ["a1"], "role": "approved"},
            {"title": "Context", "lines": ["b"], "role": "context"}],
         "answers": [{"label": "Delete anyway", "answer": "once", "loses_work": true},
            {"label": "Keep", "answer": "deny", "reason": true}]}
        """)
    var open = OpenQuestion(asked)
    let (lost, context) = (asked.details[0], asked.details[1])
    #expect(open.isUnfolded(lost) && !open.isUnfolded(context))
    open.toggleDetails()
    #expect(open.isUnfolded(lost) && open.isUnfolded(context))
    open.toggle(lost)
    open.toggleDetails()
    #expect(open.isUnfolded(lost) && !open.isUnfolded(context))
    #expect(open.rows.first?.place == .answers(.primary(losesWork: true)))
}

/// A question keeps what the user did while another one shows, and starts over when it asks something else.
@MainActor
@Test func aQuestionPushedAsideComesBackAsItWas() throws {
    let store = Store(
        endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)
    let json = { (title: String, waiting: Int) in
        try made(
            """
            {"id": "t", "class": "input", "title": "\(title)", "asker": {"kind": "extension"}, "waiting": \(waiting),
             "fields": [{"id": "value", "label": "", "kind": "text", "value": "", "multiline": false,
                "required": false}],
             "answers": [{"label": "Send", "answer": "send"}]}
            """)
    }
    var open = store.openQuestion(7, try json("Notes", 0))
    open.setText(.field("value"), "half")
    store.keep(7, open)
    let approval = OpenQuestion(
        try made(
            """
            {"id": "p", "class": "approval", "title": "Run?", "asker": {"kind": "agent"}, "waiting": 1,
             "answers": [{"label": "Allow", "answer": "once", "loses_work": false}]}
            """))
    store.keep(7, approval)
    #expect(store.openQuestion(7, try json("Notes", 3)).text(.field("value")) == "half")
    #expect(store.openQuestion(8, try json("Notes", 0)).text(.field("value")) == "", "another session's")
    #expect(store.openQuestion(7, try json("Other", 0)).text(.field("value")) == "", "it asks something else")
}
