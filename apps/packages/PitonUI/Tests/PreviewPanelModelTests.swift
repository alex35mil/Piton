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
    private func window(device: ClientDevice = .mac, beside: Double? = 640) throws -> ActionHandler {
        let actions = handler(device: device)
        actions.store.sessions = [
            try liveSession(
                .idle,
                [
                    "previews": .object([
                        "newest": .object(["preview": .integer(1), "revision": .integer(1)]), "unseen": .bool(true),
                        "changes": .integer(0),
                    ])
                ])
        ]
        actions.select(7)
        actions.focused = .prompt
        actions.openReviewPanel(.newest, of: 7)
        actions.reviewPanel?.change { $0.loaded([preview(2)]) }
        actions.reviewPanelBeside = beside
        return actions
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
        #expect(actions.path == KeymapContext.reviewPanel.path)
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

    /// In the mockup what's typed is the page's, Esc too; the keys with ⌘ stay the app's.
    @Test func theFocusedMockupTakesWhatsTyped() async throws {
        let actions = try window()
        let model = try #require(actions.reviewPanel)
        model.focused = true
        #expect(actions.path == KeymapContext.reviewPanel.path && !actions.promptHasKeys)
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
        for actions in [try window(beside: nil), try window(device: .iphone, beside: nil)] {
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
