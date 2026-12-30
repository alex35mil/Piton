import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

private let save = PagePart(
    target: .element(
        TargetElement(
            on: .page(tag: "button", selector: "#save"), role: "button", name: "Save",
            bounds: TargetBounds(x: 0, y: 0, width: 80, height: 30))),
    frame: CGRect(x: 0, y: 0, width: 80, height: 30))

/// Writing comments, and sending them with what was typed a moment ago.
@MainActor
struct PreviewCommentingTests {
    /// The host's side: the comments it has, and what it was asked, in order.
    @MainActor private final class Host {
        var comments: [PreviewComment] = []
        /// The preview's newest.
        var revision = 1
        var asked: [String] = []
        var refuses = false
        /// A comment is on its way here.
        var adding = false
        var question: Question?
        /// Told of each change, as the session list tells the app.
        var changed: () -> Void = {}

        func ask(_ what: String) throws {
            if refuses { throw CocoaError(.coderReadCorrupt) }
            asked.append(what)
            changed()
        }

        var preview: Preview {
            Preview(
                id: 1, title: "Settings", seen: 0,
                revisions: (1...revision).map { number in
                    PreviewRevision(
                        number: number, at: Int64(number),
                        variants: ["Cards", "List"].map { PreviewVariant(name: $0, content: .page) })
                },
                comments: comments)
        }

        func put(_ number: Int, _ text: String) {
            comments.removeAll { $0.number == number }
            comments.append(
                PreviewComment(
                    number: number, revision: 1, variant: 0, size: CommentedSize(name: .panel, width: 1, height: 1),
                    target: save.target, text: text, at: 1, state: .draft))
        }

        var comment: PreviewCommenting.Host {
            PreviewCommenting.Host(
                add: { new in
                    self.adding = true
                    // Later than the next key.
                    try await Task.sleep(for: .milliseconds(20))
                    try self.ask("add \(new.text)")
                    self.put(1, new.text)
                    return 1
                },
                edit: { of, text in
                    try self.ask("edit \(of.number) \(text)")
                    self.put(of.number, text)
                },
                delete: { of in
                    try self.ask("delete \(of.number)")
                    self.comments.removeAll { $0.number == of.number }
                })
        }
    }

    private func model(_ host: Host) async throws -> PreviewPanelModel {
        let model = PreviewPanelModel(
            session: 7, .newest,
            host: PreviewPanelModel.Host(
                list: {
                    let preview = host.preview
                    try await Task.sleep(for: .milliseconds(10))
                    return [preview]
                }, html: { _ in Data("<p>".utf8) }, comments: host.comment,
                send: { try host.ask("send \($0)") }, question: { host.question },
                answer: { _, answer in try host.ask("answer \(answer.kind.rawValue) \(answer.fields.keys.sorted())") }))
        for _ in 0..<200 {
            if case .loaded = model.page { return model }
            try await Task.sleep(for: .milliseconds(5))
        }
        Issue.record("the page never loaded")
        return model
    }

    private func new(_ host: Host) -> CommentWriting {
        let page = PreviewPageRef(revision: PreviewRevisionRef(preview: 1, revision: 1), variant: 0)
        return CommentWriting(
            CommentWriting.New(
                on: page, key: "K", size: CommentedSize(name: .panel, width: 1, height: 1), target: save.target,
                picture: Data()),
            part: save, host: host.comment, changed: {})
    }

    @Test func aCommentIsAddedOnceAndThenEdited() async throws {
        let host = Host()
        let writing = new(host)
        writing.text = "Big"
        async let first: Void = writing.save()
        while !host.adding { await Task.yield() }
        writing.text = "Bigger "
        try await first
        #expect(writing.number == 1)
        try await writing.settle()
        #expect(host.asked == ["add Big", "edit 1 Bigger"])
        try await writing.save()
        #expect(host.asked.count == 2, "nothing new to save")
    }

    /// Its row is the same one while it gets its number, and once the list has it: another would lose the caret.
    @Test func theCommentBeingWrittenKeepsItsRow() async throws {
        let host = Host()
        let writing = new(host)
        let heading = CommentEntry.ID.heading(.thisRevision)
        func rows() -> [CommentEntry.ID] {
            var panel = PreviewPanel(session: 7, .newest)
            panel.loaded([host.preview], commenting: false)
            return CommentEntry.list(panel.comments!, writing: writing, olderShown: false).map(\.id)
        }
        #expect(rows() == [heading, .writing])
        writing.text = "Big"
        try await writing.save()
        #expect(writing.number == 1 && rows() == [heading, .writing])
        let listed = host.comments
        host.comments = []
        #expect(rows() == [heading, .writing], "before the list has it")
        host.comments = listed
        host.put(2, "Other")
        #expect(rows() == [heading, .writing, .number(2)])
    }

    /// Another revision shown meanwhile puts it in another group: the same row all the same. Older is only its heading.
    @Test func theCommentBeingWrittenKeepsItsRowInAnotherGroup() throws {
        func comment(_ number: Int, _ state: PreviewComment.State) -> PreviewComment {
            PreviewComment(
                number: number, revision: 1, variant: 0, size: CommentedSize(name: .panel, width: 1, height: 1),
                target: save.target, text: "x", at: 1, state: state)
        }
        var panel = PreviewPanel(session: 7, .newest)
        panel.loaded(
            [
                Preview(
                    id: 1, title: "Settings", seen: 0,
                    revisions: (1...3).map {
                        PreviewRevision(
                            number: $0, at: Int64($0), variants: [PreviewVariant(name: "A", content: .page)])
                    }, comments: [comment(1, .draft), comment(2, .answered(at: 2, revision: 2, text: "Did"))])
            ], commenting: false)
        let writing = CommentWriting(
            PreviewCommentRef(preview: 1, number: 1), text: "x", host: Host().comment, changed: {}, thenChooses: false)
        func rows(_ olderShown: Bool = false) -> [CommentEntry.ID] {
            CommentEntry.list(panel.comments!, writing: writing, olderShown: olderShown).map(\.id)
        }
        #expect(rows() == [.heading(.toCheck), .writing, .heading(.older)])
        #expect(rows(true) == [.heading(.toCheck), .writing, .heading(.older), .number(2)])
        panel.show(revision: 1)
        #expect(rows() == [.heading(.thisRevision), .writing, .number(2)])
    }

    /// Delete in the row being written, before and after the host has the comment.
    @Test func aCommentIsDeletedWhileItsWritten() async throws {
        let host = Host()
        let model = try await model(host)
        let commenting = try #require(model.commenting)
        for text in ["", "Big"] {
            let writing = new(host)
            commenting.write(writing)
            writing.text = text
            if !text.isEmpty { try await writing.save() }
            await commenting.discard()
            #expect(commenting.writing == nil && host.comments.isEmpty)
        }
        #expect(host.asked == ["add Big", "delete 1"])
    }

    @Test func pinsOnOnePartStandSideBySide() {
        let part = CGRect(x: 10, y: 20, width: 100, height: 40)
        let corners = CommentPins.corners([
            3: part, 1: part, 2: CGRect(x: 14, y: 22, width: 5, height: 5), 4: part.offsetBy(dx: 0, dy: 60),
        ])
        #expect(corners[1] == part.origin && corners[4] == CGPoint(x: 10, y: 80))
        #expect(corners[2] == CGPoint(x: 14 + PitonPin.size + 2, y: 22))
        #expect(corners[3] == CGPoint(x: 10 + 2 * (PitonPin.size + 2), y: 20))
    }

    @Test func whatsTypedIsSavedByItself() async throws {
        let host = Host()
        let writing = new(host)
        writing.text = "Bigger"
        for _ in 0..<200 where host.asked.isEmpty { try await Task.sleep(for: .milliseconds(10)) }
        #expect(host.asked == ["add Bigger"])
    }

    @Test func anEmptyCommentIsNoneAndAnEmptiedOneGoes() async throws {
        let host = Host()
        try await new(host).settle()
        #expect(host.asked.isEmpty)
        let writing = new(host)
        writing.text = "x"
        try await writing.save()
        writing.text = " "
        try await writing.save()
        #expect(host.asked == ["add x"], "still being written")
        try await writing.settle()
        #expect(host.asked == ["add x", "delete 1"])
    }

    @Test func aSaveThatFailsKeepsTheCommentOpen() async throws {
        let host = Host()
        host.refuses = true
        let writing = new(host)
        writing.text = "Bigger"
        await #expect(throws: (any Error).self) { try await writing.settle() }
        #expect(writing.failure != nil && writing.text == "Bigger")
        host.refuses = false
        try await writing.settle()
        #expect(writing.failure == nil && host.asked == ["add Bigger"])
    }

    /// Send, and a pick, take what was typed a moment before.
    @Test func sendingSavesWhatsBeingWrittenFirst() async throws {
        let host = Host()
        host.put(1, "Big")
        let model = try await model(host)
        await model.commenting.edit(host.comments[0], of: 1)
        let writing = try #require(model.commenting.writing)
        writing.text = "Bigger"
        try await model.sendComments()
        #expect(host.asked == ["edit 1 Bigger", "send 1"])
        #expect(model.commenting.writing == nil)

        await model.commenting.edit(host.comments[0], of: 1)
        model.commenting.writing?.text = "Biggest"
        host.refuses = true
        await #expect(throws: (any Error).self) { try await model.sendComments() }
        #expect(host.asked.count == 2, "nothing is sent without it")
        #expect(model.commenting.writing?.failure != nil && !model.isSending)
        host.refuses = false

        host.question = try pick()
        #expect(!model.canSend, "the drafts go with the pick")
        try await model.answerPick(skipping: false)
        #expect(host.asked.suffix(2) == ["edit 1 Biggest", "answer send [\"variant\"]"])
    }

    /// The host tells of a comment's save while the panel reads the list again for it: Send still sends it.
    @Test func theFirstCommentIsSentThoughTheListIsStillRead() async throws {
        let host = Host()
        let model = try await model(host)
        host.changed = { [weak model] in
            Task {
                try await Task.sleep(for: .milliseconds(3))
                model?.refresh()
            }
        }
        let writing = new(host)
        writing.text = "Bigger"
        model.commenting.write(writing)
        #expect(model.panel.comments?.drafts == 0 && model.canSend)
        try await model.sendComments()
        #expect(host.asked == ["add Bigger", "send 1"])
        #expect(model.panel.comments?.drafts == 1, "and the list is the newest")
    }

    /// A revision that arrives while a comment is chosen, written, or saved leaves it alone; one that answers the comments is
    /// shown.
    @Test func aNewRevisionWaitsForTheComment() async throws {
        let host = Host()
        let model = try await model(host)
        func arrives() async throws {
            host.revision += 1
            model.refresh()
            for _ in 0..<200 where model.panel.shown?.preview.revisions.count != host.revision {
                try await Task.sleep(for: .milliseconds(5))
            }
        }
        model.commenting.toggle()
        try await arrives()
        #expect(model.commenting.phase == .choosing(nil) && model.panel.shown?.revision.number == 1)

        let writing = new(host)
        model.commenting.write(writing)
        writing.text = "Bigger"
        async let saved: Void = writing.save()
        while !host.adding { await Task.yield() }
        try await arrives()
        try await saved
        #expect(model.commenting.writing === writing && model.panel.shown?.revision.number == 1)
        await model.commenting.leave()
        try await arrives()
        #expect(model.panel.shown?.revision.number == 1 && model.panel.comments?.drafts == 1, "it isn't sent")

        try await model.sendComments()
        #expect(model.panel.shown?.revision.number == 1, "what was offered stays so")
        host.comments = []
        try await arrives()
        #expect(model.panel.shown?.revision.number == 5)
    }

    /// An emptied draft was withdrawn: neither Send nor a pick gives the agent its old text.
    @Test func anEmptiedDraftIsNeverSent() async throws {
        let host = Host()
        host.put(1, "Remove the header")
        let model = try await model(host)
        await model.commenting.edit(host.comments[0], of: 1)
        model.commenting.writing?.text = ""
        #expect(model.canSend)
        try await model.sendComments()
        #expect(host.asked == ["delete 1"] && model.commenting.writing == nil, "nothing is left to send")

        host.put(1, "Remove the header")
        await model.commenting.edit(host.comments[0], of: 1)
        model.commenting.writing?.text = " "
        host.question = try pick()
        try await model.answerPick(skipping: false)
        #expect(host.asked.suffix(2) == ["delete 1", "answer send [\"variant\"]"])
    }

    /// On the card or in the panel, a pick is one operation: the writing ends with it. A skip leaves it alone.
    @Test func aPickAnsweredOnItsCardEndsTheWriting() async throws {
        let host = Host()
        host.put(1, "Big")
        let model = try await model(host)
        host.question = try pick()
        let asked = try #require(PreviewPick(host.question))
        await model.commenting.edit(host.comments[0], of: 1)
        model.commenting.writing?.text = "Bigger"
        host.refuses = true
        await #expect(throws: (any Error).self) { try await model.answer(asked, with: asked.picking("Cards")) }
        #expect(host.asked.isEmpty, "not without the comment")
        host.refuses = false
        try await model.answer(asked, with: asked.skipping)
        #expect(host.asked == ["answer dismiss []"] && model.commenting.writing != nil)
        try await model.answer(asked, with: asked.picking("Cards"))
        #expect(host.asked.suffix(2) == ["edit 1 Bigger", "answer send [\"variant\"]"])
        #expect(model.commenting.phase == .idle)
    }

    /// Any other question is answered whatever becomes of a comment.
    @Test func anotherQuestionHasNothingToDoWithTheComment() async throws {
        let actions = handler()
        actions.store.sessions = [try liveSession(.needsInput)]
        actions.select(7)
        actions.openReviewPanel(.newest, of: 7)
        let host = Host()
        host.put(1, "Big")
        let commenting = try #require(actions.reviewPanel?.commenting)
        await commenting.edit(host.comments[0], of: 1)
        let writing = try #require(commenting.writing)
        writing.text = "Bigger"
        // There's no host here: the answer fails by itself, and at once.
        await #expect(throws: Connection.RequestError.self) {
            try await actions.answer(QuestionCardTests.command(), with: QuestionAnswer(.once), in: 7)
        }
        #expect(writing.failure == nil && commenting.writing === writing, "the comment wasn't touched")
    }

    /// Refused for good, a change can be given up; and one sent from another device isn't written any more.
    @Test func aCommentNeverHoldsTheUser() async throws {
        let host = Host()
        host.put(1, "Big")
        let model = try await model(host)
        let commenting = try #require(model.commenting)
        await commenting.edit(host.comments[0], of: 1)
        commenting.writing?.text = "Bigger"
        host.refuses = true
        #expect(await !commenting.leave())
        #expect(await !commenting.leave(), "never given up by itself")
        #expect(commenting.press(KeyChord(.escape)))
        #expect(commenting.phase == .idle)
        host.refuses = false

        await commenting.edit(host.comments[0], of: 1)
        let draft = host.comments[0]
        host.comments = [
            PreviewComment(
                number: 1, revision: 1, variant: 0, size: draft.size, target: draft.target, text: draft.text, at: 1,
                state: .sent(at: 2))
        ]
        model.refresh()
        for _ in 0..<100 where commenting.writing != nil { try await Task.sleep(for: .milliseconds(5)) }
        #expect(commenting.phase == .idle)
    }

    private func pick() throws -> Question {
        try JSON.object([
            "id": .string("q"), "class": .string("input"), "title": .string("Which one?"),
            "asker": .object(["kind": .string("agent")]), "waiting": .integer(0),
            "subject": .object([
                "kind": .string("preview"), "preview": .integer(1), "revision": .integer(1), "title": .string("S"),
            ]),
            "fields": .array([
                .object([
                    "id": .string("variant"), "label": .string(""), "kind": .string("choice"), "own": .bool(true),
                    "options": .array([]),
                ])
            ]),
            "answers": .array([.object(["answer": .string("send"), "label": .string("Send")])]),
        ]).decode(Question.self)
    }

    // MARK: Keys

    /// Beside a prompt box with the focus, choosing and writing take the keys and give them back.
    @Test func commentingHasTheKeysUntilItsLeft() async throws {
        let actions = handler()
        actions.store.sessions = [try liveSession(.idle)]
        actions.select(7)
        actions.focused = .prompt
        actions.openReviewPanel(.newest, of: 7)
        actions.roomMeasured(.roomy)
        let host = Host()
        host.put(1, "Big")
        let commenting = try #require(actions.reviewPanel?.commenting)
        #expect(actions.activeOverlayKeys == nil && actions.promptHasKeys)
        #expect(!actions.canRun(.reviewPanel(.comment)), "there's no page yet")

        // A draft opened from the list.
        await commenting.edit(host.comments[0], of: 1)
        #expect(actions.activeOverlayKeys === commenting && !actions.promptHasKeys)
        #expect(actions.path == KeymapContext.focusedReviewPanel.path && actions.typingBox == nil)
        #expect(actions.isFront(nil), "the conversation is still beside it")
        #expect(!commenting.press(KeyChord(.a)) && !commenting.press(KeyChord(.down)), "the field's")
        #expect(commenting.press(KeyChord(.return)))
        for _ in 0..<100 where commenting.isActive { try await Task.sleep(for: .milliseconds(5)) }
        #expect(commenting.phase == .idle && actions.promptHasKeys)

        // A press in the prompt box takes them back at once.
        await commenting.edit(host.comments[0], of: 1)
        actions.returnToPrompt()
        #expect(actions.promptHasKeys && actions.activeOverlayKeys == nil)

        // Nor does it have them under a modal.
        for _ in 0..<100 where commenting.isActive { try await Task.sleep(for: .milliseconds(5)) }
        await commenting.edit(host.comments[0], of: 1)
        let modal = UUID()
        actions.modals.push(modal) {}
        #expect(actions.activeOverlayKeys == nil)
        actions.modals.remove(modal)
        #expect(actions.activeOverlayKeys === commenting)
    }

    @Test func escLeavesOneStepAtATime() async throws {
        let model = try await model(Host())
        let commenting = try #require(model.commenting)
        commenting.toggle()
        #expect(commenting.phase == .choosing(nil))
        let host = Host()
        host.put(1, "Big")
        await commenting.edit(host.comments[0], of: 1)
        #expect(commenting.press(KeyChord(.escape)))
        for _ in 0..<100 where commenting.writing != nil { try await Task.sleep(for: .milliseconds(5)) }
        #expect(commenting.phase == .choosing(nil), "back to choosing")
        #expect(commenting.press(KeyChord(.escape)))
        #expect(commenting.phase == .idle)
        #expect(!commenting.press(KeyChord(.escape)), "not its key any more")
    }
}
