import Foundation
import PitonKit

/// A session's open Review Panel: `PreviewPanel`, with the previews and the shown page read from the host, and the
/// user's comments on it (`PreviewCommenting` while one is chosen or written).
@MainActor
@Observable
final class PreviewPanelModel {
    /// The shown page's HTML.
    enum Page: Equatable {
        case loading
        /// Another revision took this page's place by itself: this one stays on screen until the other is read.
        case replacing(PreviewPageRef, Data)
        /// Here, and `painted` once its web view shows it.
        case loaded(PreviewPageRef, Data, painted: Bool)
        case failed(String)
    }

    /// What it asks the host.
    struct Host {
        var list: () async throws -> [Preview]
        var html: (PreviewPageRef) async throws -> Data
        var comments: PreviewCommenting.Host
        var send: (PreviewID) async throws -> Void
        /// The question the session asks now.
        var question: () -> Question?
        var answer: (Question, QuestionAnswer) async throws -> Void
    }

    private(set) var panel: PreviewPanel
    private(set) var page = Page.loading {
        didSet {
            switch page {
            // There's no page to have it.
            case .failed: pageLeft()
            // The next page takes the focus over.
            case .loading, .replacing, .loaded: break
            }
        }
    }
    /// How the page comes on screen.
    private(set) var entrance = PageView.Entrance.fading
    /// The mockup can't have the keyboard focus any more, or gives it back.
    @ObservationIgnored var pageLeft: @MainActor () -> Void = {}
    /// What the page is laid out at, as the view last had it.
    @ObservationIgnored var layout = CGSize.zero
    private(set) var commenting: PreviewCommenting!
    /// Where the pins are on the page, by comment; none for one that isn't in view.
    private(set) var pins: [Int: CGRect] = [:]
    /// Another page is loaded: its pins are looked for anew.
    private(set) var loads = 0
    /// The comment the user went to last, by number.
    private(set) var selected: Int?
    var commentsFolded = false
    /// Whether the comments answered before the shown revision are listed.
    var olderShown = false
    /// Comments or a pick are on their way: nothing else is sent meanwhile.
    private(set) var isSending = false

    private let host: Host
    private var listing: Task<Void, Never>?
    private var reading: (page: PreviewPageRef, task: Task<Void, Never>)?
    /// Follows Esc in the shown page.
    private var leaving: Task<Void, Never>?
    /// A comment's part to scroll to, once its page is loaded.
    @ObservationIgnored private var revealing: Target?

    init(session: SessionKey, _ wanted: PreviewPanel.Wanted, host: Host) {
        panel = PreviewPanel(session: session, wanted)
        self.host = host
        commenting = PreviewCommenting(
            host: host.comments,
            shown: { [weak self] in
                guard let self, let shown = panel.shown, case .loaded = page else { return nil }
                return (
                    shown.page, CommentedSize(name: panel.size, width: layout.width, height: layout.height)
                )
            },
            changed: { [weak self] in await self?.reread() })
        refresh()
    }

    convenience init(store: Store, session: SessionKey, _ wanted: PreviewPanel.Wanted) {
        self.init(
            session: session, wanted,
            host: Host(
                list: { try await store.previews(session) },
                html: { try await store.previewPage($0) },
                comments: PreviewCommenting.Host(
                    add: { try await store.addComment($0) }, edit: { try await store.editComment($0, text: $1) },
                    delete: { try await store.deleteComment($0) }),
                send: { try await store.sendComments($0) },
                question: { store.models[session]?.state?.question },
                answer: { try await store.answer(session, question: $0.id, with: $1) }))
    }

    /// Reads the session's previews: as it opens, and whenever there may be something new for the user to see
    /// (`ActionHandler.previewsLookedAt`). A new revision may take the shown one's place.
    func refresh() {
        listing?.cancel()
        listing = Task {
            let read: Result<[Preview], any Error>
            do { read = .success(try await host.list()) } catch { read = .failure(error) }
            guard !Task.isCancelled else { return }
            switch read {
            case .success(let previews):
                panel.loaded(previews, commenting: commenting.isActive)
                readPage(.byItself)
                for preview in previews { commenting.listed(preview.comments, of: preview.id) }
            case .failure(let error): change { $0.failed(String(describing: error)) }
            }
        }
    }

    /// Reads them again, and waits for the newest reading: another may take over from this one meanwhile.
    private func reread() async {
        refresh()
        while let waited = listing {
            await waited.value
            if waited == listing { break }
        }
    }

    /// Reads again what failed.
    func retry() {
        switch panel.state {
        case .showing:
            reading = nil
            readPage(.asked)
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
        readPage(.asked)
    }

    /// The shown page couldn't be shown, though its HTML is here.
    func pageFailed(_ why: String) { page = .failed(why) }

    /// Why another page is shown.
    private enum Turn {
        /// The user went there: the last one goes at once, as its name does.
        case asked
        /// A new revision came: the last one stays until it's here, so nothing flashes.
        case byItself
    }

    private func readPage(_ turn: Turn) {
        guard let wanted = panel.shown?.page else {
            reading?.task.cancel()
            reading = nil
            page = .loading
            pageLeft()
            return
        }
        guard reading?.page != wanted else { return }
        reading?.task.cancel()
        switch (turn, page) {
        case (.byItself, .loaded(let last, let html, _)), (.byItself, .replacing(let last, let html)):
            page = .replacing(last, html)
            entrance = .overLast
        case (.byItself, .loading), (.byItself, .failed), (.asked, _):
            page = .loading
            entrance = loads == 0 ? .fading : .atOnce
        }
        let task = Task {
            let read: Page
            do { read = .loaded(wanted, try await host.html(wanted), painted: false) } catch {
                read = .failed(String(describing: error))
            }
            guard !Task.isCancelled else { return }
            page = read
        }
        reading = (wanted, task)
    }

    /// Whether what's to be shown isn't on screen yet: the previews, the page's HTML, or the page in its web view.
    var isLoading: Bool {
        switch panel.state {
        case .loading: true
        case .failed, .gone: false
        case .showing:
            switch page {
            case .loading, .replacing: true
            case .loaded(_, _, let painted): !painted
            case .failed: false
            }
        }
    }

    // MARK: Comments

    /// The page's web view shows it, or goes.
    func pageLoaded(_ reader: PageReader?) {
        switch page {
        case .loaded(let ref, let html, _) where reader != nil: page = .loaded(ref, html, painted: true)
        // A web view that goes does so for another page, or with the panel.
        case .loaded, .replacing, .loading, .failed: break
        }
        commenting.pageChanged(reader)
        pins = [:]
        leaving?.cancel()
        guard let reader else { return }
        loads += 1
        // Esc the page has no use for takes the focus out of it.
        leaving = Task { [weak self] in
            while await reader.escaped(), !Task.isCancelled { self?.pageLeft() }
        }
        if let revealing {
            self.revealing = nil
            Task { await reader.reveal(revealing) }
        }
    }

    /// Whether the comments show at all: once there's one, or one is chosen or written.
    var listsComments: Bool { commenting.isActive || !(panel.comments?.all.isEmpty ?? true) }

    /// Whether they're folded now: never while one is written.
    var showsCommentsFolded: Bool { commentsFolded && commenting.writing == nil }

    /// Whether there's a Send: a pick takes the drafts with it instead.
    var sendsComments: Bool { pick == nil && panel.comments?.drafts ?? 0 > 0 }

    /// What has a pin on the shown page, and the part of a new comment being written.
    struct Followed: Hashable {
        let load: Int
        let comments: [Int]
        let targets: [Target]
    }

    var followed: Followed {
        let pinned = panel.comments?.onPage.filter { $0.hasPin(at: panel.size) } ?? []
        let writing = commenting.writing.flatMap { $0.part == nil ? nil : $0.target }
        return Followed(
            load: loads, comments: pinned.map(\.number), targets: pinned.map(\.target) + [writing].compactMap { $0 })
    }

    /// Keeps the pins on their parts as the page moves, until it's cancelled.
    func follow(_ followed: Followed) async {
        guard let reader = commenting.reader, !followed.targets.isEmpty else {
            pins = [:]
            return
        }
        var now = true
        while !Task.isCancelled, let places = await reader.places(of: followed.targets, now: now) {
            guard !Task.isCancelled else { return }
            now = false
            pins = Dictionary(
                uniqueKeysWithValues: zip(followed.comments, places).compactMap { number, place in
                    place.map { (number, $0) }
                })
            if places.count > followed.comments.count, let writing = commenting.writing, let part = writing.part {
                writing.part = places.last.flatMap { $0 }.map { PagePart(target: part.target, frame: $0) } ?? part
            }
        }
    }

    /// The comment the user went to last, while it's there.
    var selectedComment: PreviewComment? { panel.comments?.all.first { $0.number == selected } }

    /// Whether there's a page that can have the keyboard focus, or one on its way.
    var hasMockup: Bool {
        switch (panel.shown, page) {
        case (.some, .loading), (.some, .replacing), (.some, .loaded): true
        case (.some, .failed), (nil, _): false
        }
    }

    /// Goes to a comment: its page, its size, and its part; a draft opens to be edited, unless it's only passed
    /// (`opening`).
    func select(_ comment: PreviewComment, opening: Bool = true) async {
        guard let shown = panel.shown else { return }
        if commenting.writing != nil, commenting.writing?.number != comment.number {
            guard await commenting.leave() else { return }
        }
        selected = comment.number
        commentsFolded = false
        let before = (shown.page, panel.size)
        change { $0.show(comment) }
        if panel.shown?.page != before.0 {
            revealing = comment.target
        } else if let reader = commenting.reader {
            // At another size the page is laid out anew first.
            if panel.size != before.1 { try? await Task.sleep(for: .milliseconds(100)) }
            await reader.reveal(comment.target)
        }
        if opening { await commenting.edit(comment, of: shown.preview.id) }
    }

    /// The comment `by` places on.
    func comment(after by: Int) -> PreviewComment? {
        panel.comments?.after(commenting.writing?.number ?? selected, by: by)
    }

    /// The pick the agent waits for, about the shown preview.
    var pick: PreviewPick? {
        guard let pick = PreviewPick(host.question()), pick.on.preview == panel.shown?.preview.id else { return nil }
        return pick
    }

    /// The variant on screen, when it's one of those to pick from.
    var pickable: PreviewVariant? {
        guard let pick, let shown = panel.shown, shown.page.revision == pick.on else { return nil }
        return shown.revision.variants[shown.variant]
    }

    /// Whether Send has something to send: a pick takes the drafts with it instead.
    var canSend: Bool {
        !isSending && pick == nil && (panel.comments?.drafts ?? 0 > 0 || !(commenting.writing?.text.isEmpty ?? true))
    }

    /// Sends every draft on the shown preview, what's being written first.
    func sendComments() async throws {
        guard canSend, let preview = panel.shown?.preview.id else { return }
        try await sending { settled in
            // Only what the user just did says there's nothing left: the list here may be older than the host's.
            switch settled {
            case .deleted(let of) where !hasDrafts(but: of): return
            case .nothing, .kept, .deleted: try await host.send(preview)
            }
        }
    }

    private func hasDrafts(but deleted: PreviewCommentRef) -> Bool {
        panel.comments?.all.contains { $0.isDraft && $0.number != deleted.number } ?? false
    }

    /// Answers the pick: with the variant on screen, or with none.
    func answerPick(skipping: Bool) async throws {
        guard let pick else { return }
        if skipping {
            try await self.answer(pick, with: pick.skipping)
        } else if let pickable {
            try await self.answer(pick, with: pick.picking(pickable.name))
        }
    }

    /// Answers `pick`, here or on its card. A choice takes the drafts on its preview along, what's being written first; a
    /// skip takes none.
    func answer(_ pick: PreviewPick, with answer: QuestionAnswer) async throws {
        guard !isSending else { return }
        let answers = { try await self.host.answer(pick.question, answer) }
        switch answer.kind {
        case .send where commenting.writing.map { $0.preview == pick.on.preview } ?? true:
            try await sending { _ in try await answers() }
        case .once, .untilSettled, .session, .always, .deny, .yes, .no, .send, .dismiss: try await answers()
        }
    }

    /// The one way comments go to the agent: what's being written is settled first, and nothing is sent when it can't be;
    /// what's sent isn't written any more.
    private func sending(_ send: (CommentWriting.Settled) async throws -> Void) async throws {
        isSending = true
        defer { isSending = false }
        let settled = try await commenting.settle()
        try await send(settled)
        await commenting.leave()
        await reread()
    }
}
