#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// The list as SwiftUI hosts it: what it reports reaches its owner's state. The list acts on its owner's commands
    /// (↓, a send, a keyboard move) and shows its session inside a SwiftUI view update; a state change made there is
    /// dropped, so the ↓ button stayed after ↓ (#808).
    @MainActor
    struct ConversationListHostTests {
        /// The owner's side, as `SessionView` keeps it: the reported position in its state, and what its body saw.
        @MainActor
        final class Seen {
            var positions: [ConversationPosition?] = []
        }

        private struct Owner: View {
            let store: Store
            let seen: Seen
            @State private var position: ConversationPosition?

            var body: some View {
                let _ = seen.positions.append(position)
                ConversationList(
                    store: store, session: 1, images: ImageLibrary(store: store), bottomInset: 80, command: nil,
                    matches: nil,
                    queue: QueueRowActions(
                        open: { _ in }, change: { _ in },
                        pending: { _ in PendingStatus(shown: .sending, entries: [], help: "") })
                ) { report in
                    switch report {
                    case .position(let new): position = new
                    case .scrolled: break
                    }
                }
            }
        }

        /// The session's first position, reported as SwiftUI first updates the list, reaches the owner's body.
        @Test func theFirstPositionReachesTheOwner() async throws {
            let store = Store(
                endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                unsent: .memory)
            let seen = Seen()
            let host = NSHostingView(
                rootView: Owner(store: store, seen: seen).environment(ActionHandler(store: store))
                    .frame(width: 400, height: 600))
            host.frame = CGRect(x: 0, y: 0, width: 400, height: 600)
            for _ in 0..<10 {
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
                if seen.positions.last??.mode == .following { break }
            }
            #expect(seen.positions.last??.mode == .following, "\(seen.positions)")
        }
    }
#endif
