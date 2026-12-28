import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

private func preview(_ revisions: Int, variants: Int = 2) -> Preview {
    Preview(
        id: 1, title: "Settings page", seen: 0,
        revisions: (1...revisions).map { number in
            PreviewRevision(
                number: number, at: Int64(number),
                variants: (0..<variants).map { PreviewVariant(name: "V\($0)", content: .page) })
        })
}

/// The Review Panel: what it reads from the host, and its place among the window's keys.
@MainActor
struct PreviewPanelModelTests {
    /// The host's previews, and the pages asked for.
    private final class Host {
        var previews: Result<[Preview], CocoaError> = .success([preview(1)])
        var asked: [PreviewPageRef] = []
    }

    private func model(_ host: Host) -> PreviewPanelModel {
        PreviewPanelModel(
            session: 7, .newest,
            host: PreviewPanelModel.Host(
                list: { try host.previews.get() },
                html: { page in
                    host.asked.append(page)
                    return Data("\(page.revision.revision).\(page.variant)".utf8)
                },
                comments: PreviewCommenting.Host(add: { _ in 1 }, edit: { _, _ in }, delete: { _ in }),
                send: { _ in }, question: { nil }, answer: { _, _ in }))
    }

    private func settled(_ model: PreviewPanelModel, _ done: (PreviewPanelModel) -> Bool) async throws {
        for _ in 0..<200 where !done(model) { try await Task.sleep(for: .milliseconds(5)) }
        #expect(done(model))
    }

    private func shows(_ html: String) -> (PreviewPanelModel) -> Bool {
        { model in
            guard case .loaded(_, let data) = model.page else { return false }
            return data == Data(html.utf8)
        }
    }

    @Test func aPageIsReadWhenAnotherIsShown() async throws {
        let host = Host()
        let model = model(host)
        try await settled(model, shows("1.0"))
        model.change { $0.make(.variant(1)) }
        #expect(model.page == .loading, "never the other variant's page under this one's name")
        try await settled(model, shows("1.1"))
        // Another size or place is the same page: it isn't read again, or it would start over.
        model.change { $0.size = .mobile }
        model.change { $0.place = .wholeWindow }
        // Nor when the agent shows more: what's looked at stays.
        host.previews = .success([preview(2)])
        model.refresh()
        try await settled(model) { $0.panel.newer != nil }
        #expect(shows("1.1")(model) && host.asked.count == 2)
    }

    @Test func aFailedReadIsTriedAgain() async throws {
        let host = Host()
        host.previews = .failure(CocoaError(.coderReadCorrupt))
        let model = model(host)
        try await settled(model) { if case .failed = $0.panel.state { true } else { false } }
        host.previews = .success([preview(1)])
        model.retry()
        try await settled(model, shows("1.0"))
        model.focused = true
        model.pageFailed("it stopped")
        #expect(!model.focused, "there's no page to have the keys")
        model.retry()
        try await settled(model, shows("1.0"))
        #expect(host.asked.count == 2)
    }

    // MARK: Keys

    /// A window on session 7, whose agent showed something, with its Review Panel open.
    private func window(device: ClientDevice = .mac, fits: Bool = true) throws -> ActionHandler {
        let actions = handler(device: device)
        actions.store.sessions = [try showing(1)]
        actions.select(7)
        actions.focused = .prompt
        actions.openReviewPanel(.newest, of: 7)
        actions.reviewPanel?.change { $0.loaded([preview(2)]) }
        actions.reviewPanelBeside = fits ? Self.split : nil
        return actions
    }

    private static let split = PreviewPanelSplit(400, in: 1200, column: 400...860)

    /// Session 7, whose agent showed `revision` last; none yet: nothing.
    private func showing(_ revision: Int64?, unseen: Bool = true) throws -> SessionEntry {
        try liveSession(
            .idle,
            revision.map {
                [
                    "previews": .object([
                        "newest": .object(["preview": .integer(1), "revision": .integer($0)]),
                        "unseen": .bool(unseen), "changes": .integer(0),
                    ])
                ]
            } ?? [:])
    }

    private let wholeWindow = KeyChord(.return, [.shift, .command])

    @Test func besideTheConversationItsKeysAreAroundTheConversations() throws {
        let actions = try window()
        #expect(actions.path == [.app, .reviewPanel, .conversation, .prompt])
        #expect(actions.isFront(nil) && actions.promptHasKeys, "the prompt box keeps the focus")
        #expect(actions.press(KeyChord(.return)) == .run(.sendOrSteer))
        #expect(actions.press(KeyChord(.escape)) == .passThrough, "Esc isn't the panel's there")
        #expect(actions.press(KeyChord(.right, [.control, .command])) == .run(.reviewPanel(.selectNextVariant)))
        #expect(actions.reviewPanel?.panel.shown?.variant == 1)
        #expect(actions.press(KeyChord(.down, [.control, .command])) == .run(.reviewPanel(.selectOlderRevision)))
        #expect(actions.reviewPanel?.panel.shown?.revision.number == 1)
        #expect(actions.press(KeyChord(.digit4, [.control, .command])) == .run(.reviewPanel(.showMobileSize)))
        #expect(actions.reviewPanel?.panel.size == .mobile)
        #expect(actions.press(KeyChord(.r, [.command])) == .run(.toggleReviewPanel))
        #expect(actions.reviewPanel == nil)
        #expect(actions.path == KeymapContext.prompt.path)
    }

    /// Over the window, the conversation under it gets no key: a draft isn't sent, and a question isn't answered.
    @Test func overTheWindowNothingUnderItGetsAKey() throws {
        let actions = try window()
        #expect(actions.press(wholeWindow) == .run(.reviewPanel(.toggleFullWindow)))
        #expect(actions.reviewPanelCovers && !actions.isFront(nil))
        #expect(actions.path == KeymapContext.focusedReviewPanel.path)
        #expect(actions.conversationInFront == nil && actions.typingBox == nil)
        for chord in [KeyChord(.return), KeyChord(.digit1), KeyChord(.tab), KeyChord(.space)] {
            #expect(actions.press(chord) == .passThrough, "\(chord)")
        }
        #expect(actions.press(KeyChord(.escape)) == .run(.reviewPanel(.close)))
        #expect(!actions.reviewPanelCovers && actions.reviewPanel != nil, "back beside the conversation")
        #expect(actions.isFront(nil) && actions.promptHasKeys)
        // ⌘W does the same, and the window's own only when the panel doesn't cover it.
        _ = actions.press(wholeWindow)
        #expect(actions.pressInReviewPanel(KeyChord(.w, [.command])))
        #expect(!actions.reviewPanelCovers && !actions.pressInReviewPanel(KeyChord(.w, [.command])))
    }

    @Test func aQuestionUnderThePanelIsntAnswered() throws {
        let actions = try window()
        let question = try QuestionCardTests.command()
        let place = QuestionPlace(session: 7, modal: nil)
        let card = QuestionCardModel(
            question, at: place, store: actions.store, actions: actions, boxIsEmpty: { true }, layout: { .keys })
        actions.register(question: card)
        actions.answer(at: place)
        #expect(actions.answering === card)
        #expect(actions.press(wholeWindow) == .run(.reviewPanel(.toggleFullWindow)))
        #expect(actions.answering == nil)
        #expect(actions.press(KeyChord(.digit1)) == .passThrough)
        #expect(actions.press(KeyChord(.escape)) == .run(.reviewPanel(.close)))
        #expect(actions.answering === card, "it has the keys again")
    }

    /// A window on session 7 as the user looks at it, before its agent shows `revision`.
    private func looking(device: ClientDevice = .mac, fits: Bool = true, at revision: Int64? = nil) throws
        -> ActionHandler
    {
        let actions = handler(device: device)
        actions.store.sessions = [try showing(revision, unseen: false)]
        actions.select(7)
        actions.focused = .prompt
        actions.reviewPanelBeside = fits ? Self.split : nil
        actions.store.presence = Presence(shows: 7, use: .active)
        return actions
    }

    /// What the window does as something changes (`RootView`).
    private func following(_ actions: ActionHandler, _ change: () throws -> Void) rethrows {
        let before = actions.newestMockup
        try change()
        actions.newestMockupChanged(from: before, to: actions.newestMockup)
    }

    @Test func aNewMockupOpensThePanelBesideTheConversation() throws {
        let actions = try looking()
        try following(actions) { actions.store.sessions = [try showing(1)] }
        let opened = try #require(actions.reviewPanel)
        #expect(opened.panel.state == .loading(.revision(PreviewRevisionRef(preview: 1, revision: 1))))
        #expect(!actions.reviewPanelCovers && actions.promptHasKeys && !opened.focused, "the keyboard stays")
        #expect(actions.path.last == .prompt)
        // An open one stays on what it shows.
        opened.change { $0.loaded([preview(1)]) }
        try following(actions) { actions.store.sessions = [try showing(2)] }
        #expect(actions.reviewPanel === opened && opened.panel.shown?.revision.number == 1)
        // Closed, it opens on the next.
        #expect(actions.press(KeyChord(.r, [.command])) == .run(.toggleReviewPanel))
        try following(actions) { actions.store.sessions = [try showing(3)] }
        #expect(actions.reviewPanel != nil)
    }

    @Test func aMockupDoesntOpenWhereItWouldBeInTheWay() throws {
        for actions in [try looking(fits: false), try looking(device: .iphone, fits: false)] {
            try following(actions) { actions.store.sessions = [try showing(1)] }
            #expect(actions.reviewPanel == nil, "it would cover the conversation")
        }
        // Under a dialog; and it doesn't open once that's closed.
        let actions = try looking()
        let modal = UUID()
        actions.modals.push(modal) {}
        try following(actions) { actions.store.sessions = [try showing(1)] }
        actions.modals.remove(modal)
        following(actions) {}
        #expect(actions.reviewPanel == nil)
    }

    @Test func onlyWhatsNewOpens() throws {
        let actions = try looking(at: 1)
        // Its comments changed, or another device opened it.
        try following(actions) { actions.store.sessions = [try showing(1)] }
        #expect(actions.reviewPanel == nil)
        // Going to a session that has one.
        actions.store.sessions.append(try liveSession(.idle, ["key": .integer(8)]))
        actions.select(8)
        actions.store.presence.shows = 8
        try following(actions) { actions.store.sessions[0] = try showing(2) }
        following(actions) {
            actions.select(7)
            actions.store.presence.shows = 7
        }
        #expect(actions.reviewPanel == nil)
    }

    /// The Mac counts its user away after two minutes without input: they may be waiting for it.
    @Test func whatCameWhileTheUserWasAwayOpensAsTheyreBack() throws {
        for seenElsewhere in [false, true] {
            let actions = try looking()
            following(actions) { actions.store.presence.use = .away(since: .now) }
            try following(actions) { actions.store.sessions = [try showing(1)] }
            #expect(actions.reviewPanel == nil)
            if seenElsewhere {
                try following(actions) { actions.store.sessions = [try showing(1, unseen: false)] }
            }
            following(actions) { actions.store.presence.use = .active }
            #expect((actions.reviewPanel == nil) == seenElsewhere)
        }
    }

    /// ⌘↩ sends from the panel, never from the prompt box.
    @Test func commentsAreSentOnlyWithTheKeysInThePanel() throws {
        let send = KeyChord(.return, [.command])
        let actions = try window()
        #expect(actions.press(send) == .passThrough)
        actions.reviewPanel?.focused = true
        #expect(actions.press(send) == .run(.reviewPanel(.sendComments)))
        actions.reviewPanel?.focused = false
        #expect(actions.press(send) == .passThrough)
        _ = actions.press(wholeWindow)
        #expect(actions.press(send) == .run(.reviewPanel(.sendComments)))
        #expect(actions.press(KeyChord(.s, [.control, .command])) == .passThrough, "other apps' key")
    }

    /// The panel's keys change the conversation's width, from what it is now.
    @Test func widerThePanelIsNarrowerTheConversation() throws {
        let actions = try window()
        let before = actions.besidePanelWidth
        defer { actions.resizeBesidePanel(to: before) }
        #expect(actions.press(KeyChord(.minus, [.control, .command])) == .run(.reviewPanel(.narrow)))
        #expect(actions.besidePanelWidth == 480)
        actions.reviewPanelBeside = PreviewPanelSplit(480, in: 1200, column: 400...860)
        #expect(actions.press(KeyChord(.equal, [.control, .command])) == .run(.reviewPanel(.widen)))
        #expect(actions.besidePanelWidth == 400)
    }

    /// In the mockup what's typed is the page's, Esc too (`PageReading` has what becomes of it); the keys with ⌘ stay the
    /// app's.
    @Test func theFocusedMockupTakesWhatsTyped() async throws {
        let actions = try window()
        let model = try #require(actions.reviewPanel)
        model.focused = true
        #expect(actions.path == KeymapContext.focusedReviewPanel.path && !actions.promptHasKeys)
        #expect(actions.typingBox == nil)
        for chord in [KeyChord(.a), KeyChord(.return), KeyChord(.escape)] {
            #expect(actions.press(chord) == .passThrough, "\(chord)")
        }
        #expect(actions.press(KeyChord(.digit2, [.control, .command])) == .run(.reviewPanel(.showWideSize)))
        // The floating panel over it takes the keys, its box the focus.
        actions.store.chats = [ChatEntry(chat: 2, scope: .project(source: "/p/app"), name: "app")]
        actions.float(.chat(2))
        let modal = UUID()
        actions.modals.push(modal) {}
        actions.floatingModal = modal
        #expect(actions.promptHasKeys && actions.isFront(modal))
        #expect(actions.path.contains(.floatingPanel) && !actions.path.contains(.reviewPanel))
        actions.modals.remove(modal)
        actions.closeFloating()
        model.focused = false
        #expect(actions.promptHasKeys, "the prompt box has the focus back")
    }

    /// Where it doesn't fit beside the conversation it covers it, and Esc closes it.
    @Test func withoutRoomItCoversAndEscCloses() throws {
        for actions in [try window(fits: false), try window(device: .iphone, fits: false)] {
            #expect(actions.reviewPanelCovers)
            #expect(!actions.canRun(.reviewPanel(.toggleFullWindow)) && !actions.canRun(.reviewPanel(.widen)))
            #expect(actions.press(KeyChord(.escape)) == .run(.reviewPanel(.close)))
            #expect(actions.reviewPanel == nil)
        }
    }

    @Test func aSessionsPanelComesBackWithIt() throws {
        let actions = try window()
        actions.store.sessions.append(try liveSession(.idle, ["key": .integer(8)]))
        actions.select(8)
        #expect(actions.reviewPanel == nil && !actions.canRun(.toggleReviewPanel), "its agent showed nothing")
        actions.select(7)
        #expect(actions.reviewPanel?.panel.shown != nil)
        // The Inspector covers it, and gives it back.
        actions.inspect(.diagram(MarkdownDiagram(source: "graph TD\n A --> B"), .drawing))
        #expect(actions.reviewPanel == nil && actions.path == KeymapContext.diagram.path)
        actions.inspector = nil
        #expect(actions.reviewPanel != nil)
    }
}
