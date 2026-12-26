#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A prompt control's key request (`onPromptRequest`) runs once per key, in the box in front only.
    @MainActor
    struct PromptRequestTests {
        private func layout(_ view: NSView) async {
            for _ in 0..<5 {
                view.layoutSubtreeIfNeeded()
                await Task.yield()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        private final class Runs {
            var count = 0
        }

        private func box(_ actions: ActionHandler, inModal: UUID?, runs: Runs) -> NSHostingView<AnyView> {
            let host = NSHostingView(
                rootView: AnyView(
                    Color.clear.frame(width: 100, height: 100)
                        .onPromptRequest(\.images) { _ in runs.count += 1 }
                        .environment(\.inModal, inModal)
                        .environment(actions)))
            host.frame = CGRect(x: 0, y: 0, width: 100, height: 100)
            return host
        }

        /// Once the key has run, a modal opening and closing over the box opens nothing: only the next key does.
        @Test func aModalOverTheBoxDoesNotRepeatTheRequest() async {
            let actions = ActionHandler(
                store: Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    unsent: .memory))
            let runs = Runs()
            let host = box(actions, inModal: nil, runs: runs)
            await layout(host)
            actions.perform(.attachImages, on: KeymapContext.prompt.path)
            await layout(host)
            #expect(runs.count == 1)
            let picker = UUID()
            actions.modals.push(picker) {}
            await layout(host)
            actions.modals.remove(picker)
            await layout(host)
            #expect(runs.count == 1, "a modal opening and closing isn't a key")
            actions.perform(.attachImages, on: KeymapContext.prompt.path)
            await layout(host)
            #expect(runs.count == 2)
        }

        /// The window's own box, under the floating panel, leaves the key to the panel's box.
        @Test func onlyTheBoxInFrontTakesTheRequest() async {
            let actions = ActionHandler(
                store: Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    unsent: .memory))
            let chat = UUID()
            actions.modals.push(chat) {}
            actions.floatingModal = chat
            let window = Runs()
            let floating = Runs()
            let windowBox = box(actions, inModal: nil, runs: window)
            let chatBox = box(actions, inModal: chat, runs: floating)
            await layout(windowBox)
            await layout(chatBox)
            actions.perform(.attachImages, on: KeymapContext.prompt.path)
            await layout(windowBox)
            await layout(chatBox)
            #expect(window.count == 0)
            #expect(floating.count == 1)
            actions.modals.remove(chat)
            actions.floatingModal = nil
            await layout(windowBox)
            #expect(window.count == 0, "coming back in front isn't a key")
        }
    }
#endif
