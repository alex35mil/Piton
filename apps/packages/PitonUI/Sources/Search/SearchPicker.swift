import PitonKit
import SwiftUI

/// The search picker (⇧⌘F): the newest messages of every session and chat, running or not, with every word typed. A row
/// is the message's text around the match over its session's title and project, with who wrote it and when. ↩ shows it in
/// its session, whose agent doesn't start. The host searches (`Store.searchSessions`), after a pause in the typing; the
/// last results stay while the next search runs.
struct SearchPicker: View {
    let handler: ActionHandler
    @State private var search: SearchPickerModel

    init(handler: ActionHandler) {
        self.handler = handler
        _search = State(initialValue: SearchPickerModel(handler: handler))
    }

    var body: some View {
        PickerOverlay(model: search.model, limit: .shared) { handler.searchingSessions = false }
            .onDisappear { search.end() }
    }
}

/// The search picker's page: its query, asked of the host, and what it found.
@MainActor
final class SearchPickerModel {
    let model: PickerModel
    private weak var handler: ActionHandler?
    private let store: Store
    private var query = ""
    private var found = SearchResults(results: [], words: [], more: false, reading: false)
    private var status = PickerStatus.ready
    private var searching: Task<Void, Never>?
    private let searches = Generation()

    init(handler: ActionHandler) {
        self.handler = handler
        store = handler.store
        model = PickerModel(PickerPage(context: .searchPicker, title: "Search", sections: []), keymap: handler.keymap)
        model.update(page)
    }

    func end() {
        searching?.cancel()
        searches.end()
    }

    private var page: PickerPage {
        let items = found.results.map(item)
        // The host may still be reading sessions, a first time or after the daemon was away.
        let title = found.reading ? "Search \u{00b7} Reading older sessions" : "Search"
        return PickerPage(
            context: .searchPicker, title: title, placeholder: "Search messages in every session",
            sections: [],
            search: .combined(
                found: PickerSection(found.more ? "Newest \(items.count)" : nil, items: items),
                changed: { [weak self] in self?.typed($0) }),
            status: status, empty: "Type words to find in your messages and the agents'")
    }

    private func typed(_ text: String) {
        let words = text.trimmingCharacters(in: .whitespaces)
        guard words != query else { return }
        query = words
        guard !words.isEmpty else {
            end()
            show(SearchResults(results: [], words: [], more: false, reading: false), .ready)
            return
        }
        search(after: .milliseconds(200))
    }

    private func search(after pause: Duration) {
        searching?.cancel()
        let ticket = searches.begin()
        let query = query
        status = .loading
        model.update(page)
        searching = Task {
            var pause = pause
            repeat {
                try? await Task.sleep(for: pause)
                guard !Task.isCancelled else { return }
                do {
                    let results = try await store.searchSessions(query)
                    guard searches.isCurrent(ticket) else { return }
                    // Nothing yet of what's still being read: the picker goes on waiting.
                    show(results, results.reading && results.results.isEmpty ? .loading : .ready)
                } catch {
                    guard searches.isCurrent(ticket) else { return }
                    show(found, .failed(String(describing: error)))
                    return
                }
                pause = .seconds(1)
            } while found.reading
        }
    }

    private func show(_ results: SearchResults, _ status: PickerStatus) {
        found = results
        self.status = status
        model.update(page)
    }

    private func item(_ result: SearchResult) -> PickerItem {
        let project = result.project.map { URL(fileURLWithPath: $0).lastPathComponent }
        let words = found.words
        return PickerItem(
            id: result.id, title: result.text,
            subtitle: [result.title ?? "Untitled", project].compactMap { $0 }.joined(separator: " \u{00b7} "),
            accessories: [
                .badge(result.message.role.label, .quiet), .text(MessageTime.header(result.message.at, now: .now)),
            ],
            actions: [
                PickerAction(.openSearchResult, title: "Open", systemImage: "arrow.right") { [weak handler] in
                    handler?.searchingSessions = false
                    handler?.open(result, words: words)
                }
            ])
    }
}

extension MessageRole {
    fileprivate var label: String {
        switch self {
        case .user: "You"
        case .agent: "Agent"
        }
    }
}
