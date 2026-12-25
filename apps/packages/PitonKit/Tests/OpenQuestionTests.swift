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

/// The first answer, then the one that says no, then the rest; nothing highlighted, so ↩ and ⌘↩ alone do nothing.
@Test func anApprovalOpensWithNothingHighlighted() throws {
    var open = OpenQuestion(try command())
    #expect(open.labels == ["Run in", "Allow once", "Deny…", "Allow for this session", "Always allow…"])
    #expect(open.highlighted == nil)
    #expect(!open.canAccept)
    #expect(open.accept() == .stays)
    #expect(try OpenQuestion(question("Write config.toml?")).highlighted == nil)
    #expect(try OpenQuestion(question("Delete it?")).highlighted == nil, "a yes or no isn't picked for the user")
}

@Test func theKeysMoveAroundTheRows() throws {
    var open = OpenQuestion(try command())
    open.move(by: 1)
    #expect(open.highlightedRow?.label == "Run in")
    open.move(by: -1)
    #expect(open.highlightedRow?.label == "Always allow…")
    open.move(by: 1)
    #expect(open.highlightedRow?.label == "Run in")
}

/// The switch changes from anywhere, being the only one, and stops at its ends; what it means comes with it.
@Test func whereACommandRunsIsASwitch() throws {
    var open = OpenQuestion(try command())
    open.changeSwitch(by: -1)
    #expect(open.form.picked("runtime") == .option("sandbox"))
    open.changeSwitch(by: 1)
    open.changeSwitch(by: 1)
    #expect(open.form.picked("runtime") == .option("host"))
    #expect(open.title.contains("on the host"))
    #expect(
        try open.choose("Allow once") == .answer(QuestionAnswer(.once, fields: ["runtime": .picked(.option("host"))])))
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
    #expect(open.accept() == .stays, "an empty pattern isn't one")
    #expect(open.highlighted == pattern)
    open.setText(pattern, "git push *")
    #expect(open.choose(pattern) == .stays, "↩ goes on to the next row")
    #expect(!open.isTyping)
    guard case .answer(let answer) = open.accept() else {
        Issue.record("not an answer")
        return
    }
    #expect(answer.kind == .always && answer.fields["pattern"] == .text("git push *"))
    #expect(open.back() == true)
    #expect(open.highlightedRow?.label == "Always allow…")
    #expect(open.back() == false, "nothing to go back to")
}

/// With a reason the agent gets it; without one, the run stops.
@Test func denyingAsksWhy() throws {
    var open = OpenQuestion(try command())
    #expect(try open.choose("Deny…") == .stays)
    #expect(open.title == "Why not?")
    #expect(open.highlighted == .reason && open.isTyping)
    #expect(open.choose(.reason) == .answer(QuestionAnswer(.deny)), "↩ with nothing typed")
    #expect(open.choose(.tellAgent) == .stays, "there's nothing to tell yet")
    #expect(open.highlighted == .reason)
    open.setText(.reason, "I'll push it\n")
    #expect(open.choose(.reason) == .answer(QuestionAnswer(.deny, reason: "I'll push it")))
    #expect(open.choose(.stopRun) == .answer(QuestionAnswer(.deny)))
}

@Test func aChangeOpensInFull() throws {
    var write = OpenQuestion(try question("Write config.toml?"))
    #expect(write.labels == ["Write", "Deny…", "Open full diff"])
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
    #expect(notice.highlighted == nil)
    #expect(try notice.choose("Not now") == .answer(QuestionAnswer(.deny)))
}

/// A question that's one choice is answered by choosing, and opens on the recommended option when there is one.
@Test func oneChoiceIsAnsweredByChoosing() throws {
    var plain = OpenQuestion(try question("Pick one"))
    #expect(plain.labels == ["alpha", "beta", "Dismiss"])
    #expect(plain.highlighted == nil, "none is recommended")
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
    #expect(open.accept() == .stays, "nothing typed")
    open.setText(try #require(open.highlighted), " Z ")
    #expect(open.accept() == .answer(QuestionAnswer(.send, fields: ["f": .picked(.own("Z"))])))
}

/// A lone text is sent with ↩; one of several lines breaks the line, and ⌘↩ sends it.
@Test func aTextIsSent() throws {
    let text = { (multiline: Bool) in
        try made(
            """
            {"id": "t", "class": "input", "title": "Notes", "asker": {"kind": "extension"}, "waiting": 0,
             "fields": [{"id": "value", "label": "", "kind": "text", "value": "a", "multiline": \(multiline),
                "required": false}],
             "answers": [{"label": "Send", "answer": "send"}, {"label": "Dismiss", "answer": "dismiss"}]}
            """)
    }
    var line = OpenQuestion(try text(false))
    #expect(line.isTyping)
    let sent = QuestionAnswer(.send, fields: ["value": .text("a")])
    #expect(line.choose(.field("value")) == .answer(sent))
    var lines = OpenQuestion(try text(true))
    #expect(lines.choose(.field("value")) == .newline)
    #expect(lines.accept() == .answer(sent))
}

/// A sign-in opens on its page, and what's pasted back is sent.
@Test func aLinkIsOpenedFirst() throws {
    var open = OpenQuestion(try question("Sign in"))
    #expect(open.highlighted == .link)
    #expect(open.labels == ["", "Open page", "Dismiss", "Send", "Copy link"])
    #expect(open.choose(.link) == .open("https://example.com/start"))
    #expect(open.choose(.copyLink) == .copy("https://example.com/start"))
    open.setText(.field("value"), "http://127.0.0.1/")
    let pasted = QuestionAnswer(.send, fields: ["value": .text("http://127.0.0.1/")])
    #expect(open.choose(.field("value")) == .answer(pasted))
}

/// A form's rows have their values; choosing one opens its options and comes back to it.
@Test func aFormIsRowsWithValues() throws {
    var open = OpenQuestion(try question("Use this setup?"))
    #expect(open.highlighted == .answer(.send), "filled in already")
    #expect(open.rows.first { $0.label == "Project" }?.control == .value("New: Piton"))
    #expect(open.rows.first { $0.label == "In review" }?.control == .value("Looking"))
    #expect(open.rows.first { $0.label == "Kind of work" }?.control == .check(true))
    #expect(open.rows.first { $0.label == "Kind of work" }?.heading == "Labels")
    _ = try open.choose("Gate")
    #expect(open.form.chosen("labels") == ["kind", "gate"])

    #expect(try open.choose("Project") == .stays)
    #expect(open.title == "Project")
    #expect(open.highlightedRow?.label == "New: Piton", "the chosen one")
    #expect(!open.canAccept)
    _ = try open.choose("Roadmap")
    #expect(open.step == nil)
    #expect(open.highlightedRow?.label == "Project")
    #expect(!open.labels.contains("Visible to"), "what the other option showed is gone")

    _ = try open.choose("Project")
    _ = try open.choose("Something else…")
    open.setText(try #require(open.highlighted), "Mine")
    _ = open.accept()
    #expect(open.step == nil, "back on the form, past the options")
    #expect(open.rows.first { $0.label == "Project" }?.control == .value("Mine"))

    _ = try open.choose("In review")
    #expect(open.labels == ["Something else…"])
    #expect(open.back() == true)
    guard case .answer(let answer) = open.accept() else {
        Issue.record("not an answer")
        return
    }
    #expect(answer.fields["project"] == .picked(.own("Mine")))
}

/// What's missing is highlighted instead of being sent.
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
    #expect(open.highlightedRow?.label == "In review")
    #expect(open.highlightedRow?.control == .value(nil))
    open.highlight(.answer(.send))
    #expect(open.accept() == .stays)
    #expect(open.highlightedRow?.label == "In review")
    _ = try open.choose("In review")
    _ = try open.choose("Review")
    guard case .answer = open.accept() else {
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
