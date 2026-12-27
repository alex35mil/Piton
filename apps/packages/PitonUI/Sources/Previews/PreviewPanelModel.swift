import Foundation
import PitonKit

/// A session's open Review Panel: `PreviewPanel`, with the previews and the shown page read from the host.
@MainActor
@Observable
final class PreviewPanelModel {
    /// The shown page's HTML.
    enum Page: Equatable {
        case loading
        case loaded(PreviewPageRef, Data)
        case failed(String)
    }

    private(set) var panel: PreviewPanel
    private(set) var page = Page.loading {
        didSet {
            switch page {
            // There's no page to have it.
            case .failed: focused = false
            // The next page takes it over.
            case .loading, .loaded: break
            }
        }
    }
    /// The mockup has the keyboard focus, or its next page gets it as soon as it's here.
    var focused = false

    private let list: () async throws -> [Preview]
    private let html: (PreviewPageRef) async throws -> Data
    private var listing: Task<Void, Never>?
    private var reading: (page: PreviewPageRef, task: Task<Void, Never>)?

    init(
        session: SessionKey, _ wanted: PreviewPanel.Wanted, list: @escaping () async throws -> [Preview],
        html: @escaping (PreviewPageRef) async throws -> Data
    ) {
        panel = PreviewPanel(session: session, wanted)
        self.list = list
        self.html = html
        refresh()
    }

    convenience init(store: Store, session: SessionKey, _ wanted: PreviewPanel.Wanted) {
        self.init(
            session: session, wanted, list: { try await store.previews(session) },
            html: { try await store.previewPage($0) })
    }

    /// Reads the session's previews: as it opens, and whenever the list says there's something new.
    func refresh() {
        listing?.cancel()
        listing = Task {
            let read: Result<[Preview], any Error>
            do { read = .success(try await list()) } catch { read = .failure(error) }
            guard !Task.isCancelled else { return }
            switch read {
            case .success(let previews): change { $0.loaded(previews) }
            case .failure(let error): change { $0.failed(String(describing: error)) }
            }
        }
    }

    /// Reads again what failed.
    func retry() {
        switch panel.state {
        case .showing:
            reading = nil
            readPage()
        case .loading, .failed, .gone: refresh()
        }
    }

    /// Opened on something else: a revision the panel doesn't have yet is looked for.
    func open(_ wanted: PreviewPanel.Wanted) {
        change { $0.open(wanted) }
        refresh()
    }

    /// Changes what the panel shows, and reads the page when it's another.
    func change(_ change: (inout PreviewPanel) -> Void) {
        change(&panel)
        readPage()
    }

    /// The shown page couldn't be shown, though its HTML is here.
    func pageFailed(_ why: String) { page = .failed(why) }

    private func readPage() {
        guard let wanted = panel.shown?.page else {
            reading?.task.cancel()
            reading = nil
            page = .loading
            focused = false
            return
        }
        guard reading?.page != wanted else { return }
        reading?.task.cancel()
        page = .loading
        let task = Task {
            let read: Page
            do { read = .loaded(wanted, try await html(wanted)) } catch { read = .failed(String(describing: error)) }
            guard !Task.isCancelled else { return }
            page = read
        }
        reading = (wanted, task)
    }
}
