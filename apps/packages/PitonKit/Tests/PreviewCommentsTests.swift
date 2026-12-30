import Foundation
import Testing

@testable import PitonKit

private func comment(
    _ number: Int, on revision: Int, variant: Int = 0, _ state: PreviewComment.State = .draft,
    target: Target = .position(on: .page, x: 1, y: 2), size: PreviewSize = .mobile
) -> PreviewComment {
    PreviewComment(
        number: number, revision: revision, variant: variant, size: CommentedSize(name: size, width: 390, height: 844),
        target: target, text: "\(number)", at: 1, state: state)
}

private func panel(_ comments: [PreviewComment]) -> PreviewPanel {
    let variants = ["Cards", "List"].map { PreviewVariant(name: $0, content: .page) }
    var panel = PreviewPanel(session: 7, .newest)
    panel.loaded(
        [
            Preview(
                id: 1, title: "Settings", seen: 0,
                revisions: (1...3).map { PreviewRevision(number: $0, at: Int64($0), variants: variants) },
                comments: comments)
        ], commenting: false)
    return panel
}

private func answered(_ revision: Int) -> PreviewComment.State { .answered(at: 3, revision: revision, text: "Did") }

/// On three revisions of two variants: every group has some, seen from one or another.
private let everywhere = [
    comment(1, on: 1, answered(2)), comment(2, on: 1, variant: 1, answered(3)), comment(3, on: 1, .sent(at: 2)),
    comment(4, on: 1), comment(5, on: 2, answered(3)), comment(6, on: 3, variant: 1), comment(7, on: 3, .sent(at: 2)),
]

private func groups(_ panel: PreviewPanel) -> [PreviewComments.Group: [Int]] {
    Dictionary(uniqueKeysWithValues: (panel.comments?.sections ?? []).map { ($0.group, $0.comments.map(\.number)) })
}

@Test func commentsAreGroupedFromTheShownRevision() throws {
    var shown = panel(everywhere)
    #expect(groups(shown) == [.thisRevision: [6, 7], .toCheck: [2, 3, 4, 5], .older: [1]])
    #expect(
        shown.comments?.sections.map(\.group) == [.thisRevision, .toCheck, .older], "a group without any isn't there")
    #expect(shown.comments?.drafts == 2, "wherever they are")
    #expect(shown.comments?.onPage.map(\.number) == [7], "this variant's")
    shown.show(revision: 2)
    #expect(groups(shown) == [.thisRevision: [5], .newer: [6, 7], .toCheck: [1, 2, 3, 4]])
    shown.show(revision: 1)
    #expect(groups(shown) == [.thisRevision: [1, 2, 3, 4], .newer: [5, 6, 7]])
}

/// Whichever revision is shown, no unsent comment is in the group that's folded.
@Test func whatSendSendsIsNeverFolded() throws {
    for revision in 1...3 {
        var shown = panel(everywhere)
        shown.show(revision: revision)
        let comments = try #require(shown.comments)
        let older = comments.sections.first { $0.group == .older }?.comments ?? []
        #expect(older.filter(\.isDraft).isEmpty)
        #expect(comments.all.filter(\.isDraft).count == comments.drafts)
    }
}

@Test func aCommentSaysHowFarItIs() throws {
    var shown = panel(everywhere)
    var comments = try #require(shown.comments)
    #expect(comments.standing(of: everywhere[2]) == .unanswered, "the agent has shown more since")
    #expect(comments.standing(of: everywhere[6]) == .sent)
    #expect(comments.standing(of: everywhere[3]) == .unsent)
    #expect(comments.standing(of: everywhere[0]) == .answered(revision: 2, text: "Did"))
    shown.show(revision: 1)
    comments = try #require(shown.comments)
    #expect(comments.standing(of: everywhere[2]) == .sent)
}

/// Only what differs from the shown page.
@Test func aCommentSaysWhereItIs() throws {
    var shown = panel(everywhere)
    let comments = try #require(shown.comments)
    #expect(comments.place(of: everywhere[6]) == nil)
    #expect(comments.place(of: everywhere[5]) == "List")
    #expect(comments.place(of: everywhere[0]) == "Revision 1")
    #expect(comments.place(of: everywhere[1]) == "Revision 1 \u{b7} List")
    shown.show(variant: 1)
    #expect(shown.comments?.place(of: everywhere[1]) == "Revision 1")
}

/// Going to a comment shows its revision, which groups the list anew: the keys still reach every one, and come around.
@Test func theKeysGoThroughEveryComment() throws {
    for by in [1, -1] {
        var shown = panel(everywhere)
        var at: Int?
        var reached: [Int] = []
        for _ in everywhere {
            let next = try #require(shown.comments?.after(at, by: by))
            shown.show(next)
            at = next.number
            reached.append(next.number)
        }
        #expect(Set(reached).count == everywhere.count, "\(reached)")
        #expect(shown.comments?.after(at, by: by)?.number == reached[0])
    }
    #expect(panel([]).comments?.after(nil, by: 1) == nil)
    // Going to one shows its page at its size.
    var shown = panel(everywhere)
    shown.show(everywhere[1])
    #expect(shown.shown?.page.revision.revision == 1 && shown.shown?.variant == 1 && shown.size == .mobile)
}

@Test func aPositionHasItsPinOnlyAtItsOwnSize() {
    let element = Target.element(
        TargetElement(on: .page(tag: "button", selector: "#a"), bounds: TargetBounds(x: 0, y: 0, width: 1, height: 1)))
    #expect(comment(1, on: 1, target: element).hasPin(at: .wide))
    #expect(comment(1, on: 1).hasPin(at: .mobile) && !comment(1, on: 1).hasPin(at: .wide))
}

@Test func commentsAreWhatTheHostSends() throws {
    struct Fixture: Decodable {
        let previews: [Preview]
        let subject: Question.Subject
    }
    let url = try #require(
        Bundle.module.url(forResource: "previews.json", withExtension: nil, subdirectory: "Fixtures"))
    let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: url))
    let comments = fixture.previews[0].comments
    #expect(comments.map(\.number) == [1, 2, 3])
    #expect(comments[0].state == .answered(at: 1_700_000_020_000, revision: 2, text: "Made it 20% wider"))
    #expect(comments[1].state == .sent(at: 1_700_000_020_000) && comments[2].isDraft)
    #expect(comments[0].target.title == "button \u{201c}Save\u{201d}")
    #expect(comments[2].target == .position(on: .page, x: 12, y: 300))
    #expect(fixture.subject == .preview(PreviewRevisionRef(preview: 3, revision: 2), title: "Settings page"))
}

@Test func aTargetSaysWhatItsOn() throws {
    let field = Target.element(
        TargetElement(
            on: .simulator, role: "text field", name: "Address", value: "demo", testID: "address",
            bounds: TargetBounds(x: 16, y: 120, width: 370, height: 52)))
    let point = Target.position(on: .simulator, x: 1, y: 2)
    for target in [field, point] {
        #expect(try JSONDecoder().decode(Target.self, from: JSONEncoder().encode(target)) == target)
    }
    #expect(field.json["on"] == .string("simulator") && field.json["selector"] == nil)
    #expect(field.title == "text field \u{201c}Address\u{201d}")
}

@Test func commentRequests() {
    let of = PreviewCommentRef(preview: 3, number: 2)
    let new = NewPreviewComment(
        on: PreviewPageRef(revision: PreviewRevisionRef(preview: 3, revision: 1), variant: 1), key: "K",
        size: CommentedSize(name: .wide, width: 1440, height: 900),
        target: .element(
            TargetElement(
                on: .page(tag: "p", selector: "p"), name: "Total", bounds: TargetBounds(x: 1, y: 2, width: 3, height: 4)
            )),
        text: "Bigger", picture: Data("png".utf8))
    let add = Request.commentAdd(new).json(id: "1")
    #expect(add["type"] == .string("comment.add") && add["variant"] == .integer(1) && add["key"] == .string("K"))
    #expect(add["picture"] == .string("cG5n") && add["size"]?["name"] == .string("wide"))
    #expect(add["target"]?["kind"] == .string("element") && add["target"]?["role"] == nil)
    #expect(add["target"]?["bounds"]?["height"] == .number(4))
    #expect(Request.commentEdit(of, text: "x").json(id: "1")["number"] == .integer(2))
    #expect(Request.commentDelete(of).json(id: "1")["type"] == .string("comment.delete"))
    #expect(Request.commentsSend(3).json(id: "1")["preview"] == .integer(3))
}

/// A pick is read from the question: its variants are the options of its one choice.
@Test func aPickIsAnsweredWithTheVariantsName() throws {
    func question(_ subject: JSON) throws -> Question {
        try JSON.object([
            "id": .string("q"), "class": .string("input"), "title": .string("Which one?"),
            "asker": .object(["kind": .string("agent")]), "subject": subject, "waiting": .integer(0),
            "fields": .array([
                .object([
                    "id": .string("variant"), "label": .string(""), "kind": .string("choice"), "own": .bool(true),
                    "options": .array([
                        .object(["id": .string("Cards"), "label": .string("Cards"), "recommended": .bool(false)])
                    ]),
                ])
            ]),
            "answers": .array([
                .object(["answer": .string("send"), "label": .string("Send")]),
                .object(["answer": .string("dismiss"), "label": .string("Skip")]),
            ]),
        ]).decode(Question.self)
    }
    let pick = try #require(
        PreviewPick(
            question(
                .object([
                    "kind": .string("preview"), "preview": .integer(3), "revision": .integer(2), "title": .string("S"),
                ]))))
    #expect(pick.on == PreviewRevisionRef(preview: 3, revision: 2))
    #expect(pick.picking("Cards") == QuestionAnswer(.send, fields: ["variant": .picked(.option("Cards"))]))
    #expect(pick.skipping == QuestionAnswer(.dismiss))
    #expect(try PreviewPick(question(.object(["kind": .string("text"), "text": .string("x")]))) == nil)
}
