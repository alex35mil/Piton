#if os(macOS)
    import AppKit
    import Foundation
    import PitonBenchFixture
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    extension FieldTypingTests {
        /// The floating panel drawn over the window's conversation, as `RootView` puts it.
        @MainActor
        struct FloatingPanelViewTests {
            private static let size = CGSize(width: 1100, height: 800)

            /// Session 7's conversation in the window, and what's open over it.
            private struct Screen: View {
                let actions: ActionHandler
                let viewer = ImageViewerModel()

                var body: some View {
                    SessionView(store: actions.store, session: 7, chrome: .none)
                        .overlay {
                            if let screen = actions.floating {
                                FloatingPanel(store: actions.store, screen: screen, presentation: .floating)
                            }
                        }
                        .windowOverlays(store: actions.store, isFront: true)
                        .environment(viewer)
                        .environment(actions)
                        .environment(\.theme, Theme(Theme.builtIn, appearance: .dark))
                }
            }

            /// Two live sessions: 7 with a conversation, 8 with a conversation that asks a question.
            private func window() throws -> ActionHandler {
                let actions = handler()
                actions.store.sessions = [
                    try liveSession(.idle),
                    try liveSession(
                        .needsInput, ["key": .integer(8), "title": .string("Publish the preview build")]),
                ]
                actions.store.chats = [
                    ChatEntry(chat: 2, subject: .project(.at("/p/app")), name: "app"),
                    ChatEntry(chat: 3, subject: .app, name: "Assistant"),
                ]
                actions.store.models[7] = try model(7, question: .null)
                actions.store.models[8] = try model(8, question: QuestionCardTests.commandLine())
                actions.select(7)
                return actions
            }

            private func model(_ session: SessionKey, question: JSON) throws -> SessionModel {
                let snapshot = LongConversation.snapshot(
                    session: session, seq: 0, items: LongConversation(count: 20).items, hasMore: false,
                    title: "Fix login", status: .idle)
                guard case .object(var line) = snapshot, case .object(var state)? = line["state"] else {
                    throw CocoaError(.coderInvalidValue)
                }
                state["question"] = question
                line["state"] = .object(state)
                var model = SessionModel(session: session)
                try model.apply(try JSONDecoder().decode(Snapshot.self, from: JSONEncoder().encode(JSON.object(line))))
                return model
            }

            private func settle(_ view: NSView) async {
                for _ in 0..<25 {
                    view.layoutSubtreeIfNeeded()
                    try? await Task.sleep(for: .milliseconds(20))
                }
            }

            private func withWindow(_ actions: ActionHandler, _ body: (NSView) async throws -> Void) async throws {
                let host = NSHostingView(rootView: Screen(actions: actions))
                let window = NSWindow(
                    contentRect: CGRect(origin: .zero, size: Self.size), styleMask: [.titled], backing: .buffered,
                    defer: false)
                window.isReleasedWhenClosed = false
                window.contentView = host
                window.alphaValue = 0
                window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
                window.orderBack(nil)
                defer { window.orderOut(nil) }
                await settle(host)
                try await body(host)
            }

            /// The question in the panel has the keys as it opens; closed, the window's session has them again.
            @Test func aQuestionInThePanelHasTheKeys() async throws {
                let actions = try window()
                try await withWindow(actions) { host in
                    #expect(actions.answering == nil)
                    actions.float(.session(8))
                    await settle(host)
                    let modal = try #require(actions.floatingModal)
                    #expect(actions.modals.topID == modal)
                    #expect(actions.answering?.place == QuestionPlace(session: 8, modal: modal))
                    #expect(actions.path.prefix(2) == [.app, .floatingPanel] && actions.path.contains(.question))
                    // Esc and ⌘W.
                    #expect(actions.modals.closeTop())
                    await settle(host)
                    #expect(actions.floating == nil && actions.floatingModal == nil && actions.modals.isEmpty)
                    #expect(actions.answering == nil && actions.selected == .session(7))
                }
            }

            /// ⌘T's picker opens over the panel, and the panel is in front again once it closes.
            @Test func switchSessionOpensOverThePanel() async throws {
                let actions = try window()
                try await withWindow(actions) { host in
                    actions.float(.chat(2))
                    await settle(host)
                    let modal = try #require(actions.floatingModal)
                    actions.perform(.switchSession, on: actions.path)
                    await settle(host)
                    #expect(actions.activePicker != nil && !actions.isFront(modal))
                    #expect(actions.pressInPicker(KeyChord(.return)))
                    await settle(host)
                    #expect(actions.floating == .session(8), "the first row: it needs the user")
                    #expect(actions.isFront(modal), "the same panel")
                }
            }

            /// Pictures of the panel, for a look by eye: written only when asked for.
            @Test(.enabled(if: ProcessInfo.processInfo.environment["PITON_PANEL_SHOTS"] != nil))
            func pictures() async throws {
                let folder = URL(fileURLWithPath: ProcessInfo.processInfo.environment["PITON_PANEL_SHOTS"]!)
                let draft = NewPrompt(
                    session: NewSession(project: .at("/p/app"), checkout: .newWorker), text: "Fix the login page")
                let shots: [(String, SessionScreen?)] = [
                    ("window", nil), ("question", .session(8)), ("chat", .chat(2)), ("assistant", .chat(3)),
                    ("draft", .newSession(draft)),
                ]
                for (name, screen) in shots {
                    let actions = try window()
                    try await withWindow(actions) { host in
                        if let screen { actions.float(screen) }
                        await settle(host)
                        let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                        host.cacheDisplay(in: host.bounds, to: rep)
                        try #require(rep.representation(using: .png, properties: [:]))
                            .write(to: folder.appending(path: "\(name).png"))
                    }
                }
            }
        }
    }
#endif
