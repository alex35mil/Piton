#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// A pending message is drawn as the card it lands as: swapped for its item, the conversation doesn't move. The text
    /// and images lay out the same; only the header's status and colors differ.
    @MainActor
    struct PendingMessageTests {
        private let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)

        private func height(_ view: some View) async -> CGFloat {
            let host = NSHostingView(
                rootView: view.frame(width: 520).environment(ActionHandler(store: store)))
            host.frame = CGRect(x: 0, y: 0, width: 520, height: 2000)
            for _ in 0..<5 {
                host.layoutSubtreeIfNeeded()
                await Task.yield()
                try? await Task.sleep(for: .milliseconds(20))
            }
            return host.fittingSize.height
        }

        private func user(_ text: String, images: [ImageSource], status: UserView.Status) -> UserView {
            UserView(
                markdown: MarkdownDocument(text, streaming: false, breaks: .hard), text: text, images: images,
                timestamp: 1_797_000_000_000, status: status, library: ImageLibrary(store: store),
                highlighter: CodeHighlighter(store))
        }

        @Test(arguments: [
            "hi",
            "A longer message that wraps over a few lines of the conversation's column, with `code` and **bold**.\nAnd a second line.",
        ])
        func aPendingMessageIsAsTallAsItsItem(_ text: String) async {
            let pending = PendingStatus(shown: .sending, entries: [], help: "")
            let sent = await height(user(text, images: [], status: .sent(nil)))
            #expect(await height(user(text, images: [], status: .pending(pending))) == sent)
            // Its images: the pending card's come from its draft, the item's from the session, in the same thumbnails.
            let withImages = await height(
                user(text, images: [.session(1, 1), .session(1, 2)], status: .sent(nil)))
            let pendingImages = await height(
                user(
                    text, images: [.draft(key: "d", image: "a"), .draft(key: "d", image: "b")],
                    status: .pending(pending)))
            #expect(pendingImages == withImages)
        }

        /// Sent while the agent works, it's the queue's next card: as tall as the queue entry it becomes.
        @Test func aPendingQueuedMessageIsAsTallAsItsEntry() async {
            let text = "after this, check the tests"
            let markdown = MarkdownDocument(text, streaming: false, breaks: .hard)
            func queued(_ queue: Queue, pending: [(message: PendingMessage, status: PendingStatus)]) -> some View {
                VStack(spacing: 0) {
                    QueuedMessagesView(
                        queue: queue, markdown: [1: markdown], pending: pending, session: 1,
                        images: ImageLibrary(store: store), highlighter: CodeHighlighter(store), change: { _ in },
                        edit: { _ in })
                }
            }
            let entry = await height(
                queued(
                    Queue(messages: [QueuedMessage(id: 1, lane: .followUp, text: text, state: .waiting)]), pending: []))
            let message = PendingMessage(
                message: Store.Outgoing(
                    id: "m", session: 1, text: text, mode: .followUp, draft: nil, images: [], place: .queue),
                stage: .landing, markdown: markdown)
            let pending = await height(
                queued(Queue(), pending: [(message, PendingStatus(shown: .sending, entries: [], help: ""))]))
            #expect(pending == entry)
        }
    }
#endif
