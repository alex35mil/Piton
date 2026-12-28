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
    panel.loaded([
        Preview(
            id: 1, title: "Settings", seen: 0,
            revisions: (1...3).map { PreviewRevision(number: $0, at: Int64($0), variants: variants) },
            comments: comments)
    ])
    return panel
}

/// The page's own come first, then the newest revisions'; Send counts the drafts wherever they are.
@Test func commentsAreListedFromThePageOutwards() throws {
    let sent = PreviewComment.State.sent(at: 2)
    let comments = [
        comment(1, on: 1, sent), comment(2, on: 2), comment(3, on: 3, variant: 1), comment(4, on: 3, sent),
        comment(5, on: 2, variant: 1), comment(6, on: 3),
    ]
    var shown = panel(comments)
    let listed = try #require(shown.comments)
    #expect(listed.here.map(\.number) == [4, 6])
    #expect(listed.elsewhere.map(\.number) == [3, 2, 5, 1])
    #expect(listed.drafts == 4)
    #expect(listed.after(nil, by: 1)?.number == 4 && listed.after(nil, by: -1)?.number == 1)
    #expect(listed.after(6, by: 1)?.number == 3 && listed.after(4, by: -1)?.number == 1)
    // Going to one shows its page at its size.
    shown.show(comments[4])
    #expect(shown.shown?.page.revision.revision == 2 && shown.shown?.variant == 1 && shown.size == .mobile)
    #expect(shown.comments?.here.map(\.number) == [5])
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
