import Foundation
import Testing

@testable import PitonKit

private func revision(_ number: Int, at: Int64, _ names: String...) -> PreviewRevision {
    PreviewRevision(number: number, at: at, variants: names.map { PreviewVariant(name: $0, content: .page) })
}

private let settings = Preview(
    id: 1, title: "Settings page", seen: 0,
    revisions: [revision(1, at: 10, "Cards", "List"), revision(2, at: 30, "List", "Table", "Cards")])
private let login = Preview(id: 2, title: "Login", seen: 0, revisions: [revision(1, at: 20, "Plain")])

private func ref(_ preview: PreviewID, _ revision: Int) -> PreviewRevisionRef {
    PreviewRevisionRef(preview: preview, revision: revision)
}

private func panel(_ wanted: PreviewPanel.Wanted, _ previews: [Preview] = [settings, login]) -> PreviewPanel {
    var panel = PreviewPanel(session: 7, wanted)
    panel.loaded(previews, commenting: false)
    return panel
}

private func page(_ panel: PreviewPanel) -> PreviewPageRef? { panel.shown?.page }

private func at(_ preview: PreviewID, _ revision: Int, _ variant: Int) -> PreviewPageRef {
    PreviewPageRef(revision: ref(preview, revision), variant: variant)
}

@Test func thePanelOpensOnWhatWasShownLast() {
    // Not the preview made last: Settings has the newest revision.
    #expect(page(panel(.newest)) == at(1, 2, 0))
    #expect(page(panel(.revision(ref(1, 1)))) == at(1, 1, 0))
    #expect(panel(.revision(ref(1, 9))).state == .gone)
    #expect(panel(.newest, []).state == .gone)
}

/// The settings page as of its revision `last`, with a draft on revision `draft`.
private func settingsPage(upTo last: Int, draft: Int? = nil) -> Preview {
    let third = revision(3, at: 40, "Table", "Cards")
    return Preview(
        id: 1, title: "Settings page", seen: 0, revisions: Array((settings.revisions + [third]).prefix(last)),
        comments: draft.map {
            [
                PreviewComment(
                    number: 1, revision: $0, variant: 0, size: CommentedSize(name: .panel, width: 1, height: 1),
                    target: .position(on: .page, x: 0, y: 0), text: "Bigger", at: 1, state: .draft)
            ]
        } ?? [])
}

@Test func aNewRevisionIsShownAsItArrives() {
    var shown = panel(.newest, [settingsPage(upTo: 1)])
    shown.size = .mobile
    shown.place = .wholeWindow
    shown.make(.variant(1))
    shown.loaded([settingsPage(upTo: 2), login], commenting: false)
    #expect(page(shown) == at(1, 2, 0) && shown.newer == nil, "List, by its name, in its new place")
    #expect(shown.size == .mobile && shown.place == .wholeWindow)
    shown.loaded([settingsPage(upTo: 3), login], commenting: false)
    #expect(page(shown) == at(1, 3, 0), "the first, without a List")
    // Another preview's changes nothing.
    let two = Preview(id: 2, title: "Login", seen: 0, revisions: login.revisions + [revision(2, at: 50, "Plain")])
    shown.loaded([settingsPage(upTo: 3), two], commenting: false)
    #expect(page(shown) == at(1, 3, 0))
    // Its preview went with something else's deletion.
    shown.loaded([login], commenting: false)
    #expect(shown.state == .gone)
}

/// A comment being made, or a draft on the shown revision, keeps it; once that ends, only the next revision to arrive is shown.
@Test func aNewRevisionDoesntInterruptCommenting() {
    for (commenting, draft) in [(true, nil), (false, 1), (true, 1)] {
        var shown = panel(.newest, [settingsPage(upTo: 1, draft: draft)])
        shown.loaded([settingsPage(upTo: 2, draft: draft)], commenting: commenting)
        #expect(page(shown) == at(1, 1, 0) && shown.newer?.number == 2, "offered")
        shown.make(.variant(1))
        shown.loaded([settingsPage(upTo: 2)], commenting: false)
        #expect(page(shown) == at(1, 1, 1) && shown.newer?.number == 2, "nothing moves by itself")
        shown.loaded([settingsPage(upTo: 3)], commenting: false)
        #expect(page(shown) == at(1, 3, 0))
    }
    // One on an earlier revision isn't about what's shown.
    var shown = panel(.newest, [settingsPage(upTo: 2, draft: 1)])
    shown.loaded([settingsPage(upTo: 3, draft: 1)], commenting: false)
    #expect(page(shown) == at(1, 3, 0))
}

@Test func anOlderRevisionTheUserWentToStays() {
    var shown = panel(.newest, [settingsPage(upTo: 2)])
    shown.make(.revision(-1))
    shown.make(.variant(1))
    shown.loaded([settingsPage(upTo: 3)], commenting: false)
    #expect(page(shown)?.revision == ref(1, 1) && shown.newer?.number == 3)
    // Back on the newest, it follows again; on one between, it doesn't.
    shown = panel(.newest, [settingsPage(upTo: 2)])
    shown.make(.revision(-1))
    shown.make(.revision(1))
    shown.loaded([settingsPage(upTo: 3)], commenting: false)
    #expect(page(shown)?.revision == ref(1, 3))
}

/// The list a card is opened from may be from before the panel was out of sight.
@Test func aRevisionOpenedFromAnOldListStays() {
    var shown = panel(.newest, [settingsPage(upTo: 2)])
    shown.open(.revision(ref(1, 2)))
    shown.loaded([settingsPage(upTo: 3)], commenting: false)
    #expect(page(shown) == at(1, 2, 0) && shown.newer?.number == 3)
    shown.show(revision: 3)
    #expect(shown.state == .showing(shown.shown!, .newest))
    // It was the newest.
    shown = panel(.newest, [settingsPage(upTo: 2)])
    shown.open(.revision(ref(1, 2)))
    shown.loaded([settingsPage(upTo: 2)], commenting: false)
    shown.loaded([settingsPage(upTo: 3)], commenting: false)
    #expect(page(shown)?.revision == ref(1, 3))
}

@Test func movesStayAmongWhatThereIs() {
    var shown = panel(.newest)
    shown.make(.variant(-1))
    #expect(page(shown) == at(1, 2, 2), "variants wrap")
    #expect(shown.after(.revision(1)) == nil, "revisions stop at the newest")
    shown.make(.revision(-1))
    #expect(page(shown) == at(1, 1, 0), "Cards, wherever it is there")
    #expect(shown.after(.revision(-1)) == nil)
    shown.make(.preview(1))
    #expect(page(shown) == at(2, 1, 0))
    #expect(shown.after(.variant(1)) == nil, "one variant: nowhere to go")
    shown.make(.preview(1))
    #expect(page(shown) == at(1, 2, 0), "previews wrap, to the newest revision")
}

@Test func aFailedReadIsSaidOnlyWhileNothingShows() {
    var panel = PreviewPanel(session: 7, .revision(ref(2, 1)))
    panel.failed("no host")
    #expect(panel.state == .failed(.revision(ref(2, 1)), "no host"))
    panel.loaded([settings, login], commenting: false)
    #expect(page(panel) == at(2, 1, 0), "what it was opened on, once it's here")
    panel.failed("no host")
    #expect(page(panel) == at(2, 1, 0))
    // Opened on another one from the conversation: at once.
    panel.open(.revision(ref(1, 1)))
    #expect(page(panel) == at(1, 1, 0))
    // One the list doesn't have yet is waited for.
    panel.open(.revision(ref(3, 1)))
    #expect(panel.state == .loading(.revision(ref(3, 1))))
}

/// The conversation's width and the panel's in a room.
private func shares(
    _ room: Double, own: Double = 860, most: Double = 860, chosen: PreviewPanelSplit.Chosen? = nil
) -> [Double]? {
    PreviewPanelSplit(in: room, own: own, most: most, chosen: chosen).map { [$0.conversation, $0.panel] }
}

@Test func theConversationKeepsItsWidthAndThePanelGivesWayFirst() {
    #expect(shares(2000) == [860, 1140] && shares(1460) == [860, 600])
    #expect(shares(1400) == [800, 600], "then the conversation")
    #expect(shares(1160) == [560, 600] && shares(1000) == [560, 440], "then the panel again")
    #expect(shares(920) == [560, 360] && shares(919) == nil)
    #expect(shares(1460, own: 640) == [640, 820], "one that's narrower stays so")
    #expect(shares(1460, most: 500) == [500, 960] && shares(860, most: 500) == [500, 360], "the user's maximum wins")
}

@Test func whatTheUserChoseIsKept() throws {
    let split = try #require(PreviewPanelSplit(in: 1460, own: 860, most: 1000, chosen: nil))
    let narrower = split.resized(to: 700)
    #expect(shares(1460, most: 1000, chosen: narrower) == [700, 760])
    #expect(shares(2000, most: 1000, chosen: narrower) == [700, 1300], "a larger window makes the panel larger")
    #expect(shares(1200, most: 1000, chosen: narrower) == [600, 600], "a smaller one takes from the panel first")
    // A panel the user made smaller than a good one stays so.
    let wider = split.resized(to: 980)
    #expect(shares(1460, most: 1000, chosen: wider) == [980, 480])
    #expect(split.resized(to: 100).conversation == 560 && split.resized(to: 3000).conversation == 1000, "limits")
    let tight = try #require(PreviewPanelSplit(in: 1000, own: 860, most: 860, chosen: nil))
    #expect(tight.resized(to: 900).panel == 360)
}

@Test func whereThePanelIsFollowsTheRoom() {
    let opened = PreviewPanel.Place(opened: false)
    #expect(opened == .untilRoom && opened.covers && opened.shows(false))
    #expect(opened.measured(false) == .untilRoom && opened.measured(true) == .beside)
    let beside = PreviewPanel.Place(opened: true)
    #expect(beside == .beside && beside.measured(false) == .beside && !beside.shows(false), "out of sight, and back")
    for room in [true, false] {
        #expect(PreviewPanel.Place.wholeWindow.measured(room) == .wholeWindow, "the user's")
        #expect(PreviewPanel.Place.wholeWindow.shows(room))
    }
}

@Test func previewsDecodeAsTheDaemonSendsThem() throws {
    struct Sent: Decodable {
        let previews: [Preview]
        let page: PreviewPage
        let view: ToolView
        let action: ToolAction
    }
    let url = try #require(
        Bundle.module.url(forResource: "previews.json", withExtension: nil, subdirectory: "Fixtures"))
    let sent = try JSONDecoder().decode(Sent.self, from: Data(contentsOf: url))
    let preview = try #require(sent.previews.first)
    #expect(preview.title == "Settings page" && preview.seen == 1)
    #expect(preview.revisions.map(\.variants.count) == [1, 2])
    #expect(preview.revisions[1].variants[1] == PreviewVariant(name: "List", content: .page))
    #expect(String(decoding: sent.page.data, as: UTF8.self) == "<p>Hi</p>")
    let shown = ShownPreview(preview: 3, revision: 2, title: "Settings page", variants: ["Cards", "List"])
    #expect(sent.view == .preview(shown))
    #expect(sent.action == .showed(title: "Settings page"))
    #expect(try JSONDecoder().decode(ToolView.self, from: JSONEncoder().encode(sent.view)) == sent.view)
    let request = Request.previewPage(at(3, 2, 1)).json(id: "1")
    #expect(request["type"]?.string == "preview.page" && request["variant"]?.uint64 == 1)
}

@Test func theToolRunHasWhatItsCallsShowed() throws {
    func call(_ id: Int, _ fields: String) throws -> ToolDisplay {
        let json =
            #"{"id":\#(id),"type":"tool","call_id":"c\#(id)","message":0,"status":"done","truncated":false,"#
            + #""preview":"","actions":[],\#(fields)}"#
        guard case .tool(let item) = try JSONDecoder().decode(Item.self, from: Data(json.utf8)) else {
            throw CocoaError(.coderInvalidValue)
        }
        return ToolDisplay(item)
    }
    func view(_ preview: Int, _ revision: Int) -> String {
        #"{"type":"preview","preview":\#(preview),"revision":\#(revision),"title":"T\#(preview)","variants":["A"]}"#
    }
    let direct = try call(1, #""name":"show_mockup","kind":{"type":"other"},"view":\#(view(1, 1))"#)
    let script = try call(
        2,
        #""name":"codemode","kind":{"type":"codemode","code":"","calls":[{"name":"show_mockup","args":"","#
            + #""status":"done","view":\#(view(2, 1))},{"name":"show_mockup","args":"","status":"done","view":\#(view(1, 2))}]}"#
    )
    let run = ToolRun(id: 1, calls: [direct, script], messages: [])
    #expect(run.previews.map(\.ref) == [ref(2, 1), ref(1, 2)], "each once, as it was last shown")
}
