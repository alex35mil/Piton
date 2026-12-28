import PitonKit
import SwiftUI

@testable import PitonUI

/// The search of every session over an empty window, opened as its key does, with what it reads watched as the window does.
private struct LoneSearch: View {
    let store: Store
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        GridBackground()
            .overlay {
                if actions.searchingSessions {
                    SearchBrowser(model: actions.searchBrowser, store: store, close: actions.closeSearch)
                }
            }
            .onAppear { actions.perform(.searchSessions, on: [.app]) }
            .onChange(of: actions.watchedConversations, initial: true) { old, new in
                actions.watch(new, after: old == new ? [] : old)
            }
    }
}

private func search(
    _ name: String, _ about: String, _ results: [JSON] = Fixtures.results, sizes: ScreenSizes = .both(1280, 800),
    steps: [String] = ["type title state", "wait 900"]
) -> Screen {
    Screen(
        "search/\(name)", about, sizes, data: Fixtures.searching(results, words: ["title", "state"]), steps: steps
    ) {
        LoneSearch(store: $0.store).inAppWindow($0)
    }
}

/// The search of every session: the results beside the conversation, or on their own at a phone's width.
let searchScreens: [Screen] = [
    search("empty", "Nothing typed yet", steps: []),
    search("results", "Results by session, and the first one's conversation"),
    search(
        "opened", "A result's conversation, over the results", sizes: .phone(),
        steps: ["type title state", "wait 900", "click 195,200", "wait 900"]),
    search("nothing", "No messages with the words", []),
    search("lost", "A message its conversation doesn't have any more", [Fixtures.lostResult], sizes: .mac(1280, 800)),
]
