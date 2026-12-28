import Foundation
import PitonKit

/// Commenting on the shown page of a Review Panel: choosing a part, writing about it, and saving what's written as a
/// draft on the host.
///
/// ```text
///   idle ──comment mode──▶ choosing ──a part, or a pin──▶ writing
///    ▲                      │   ▲                            │
///    └──────── Esc ─────────┘   └── ↩, Esc, another part ────┘   (back to idle when it began there)
/// ```
///
/// While it isn't idle it has the panel's keys (`OverlayKeys`), instead of the prompt box and the page.
@MainActor
@Observable
final class PreviewCommenting: OverlayKeys {
    enum Phase: Equatable {
        case idle
        /// The part the pointer or the keys are on, when there's one.
        case choosing(PagePart?)
        case writing(CommentWriting)

        static func == (one: Phase, other: Phase) -> Bool {
            switch (one, other) {
            case (.idle, .idle): true
            case (.choosing(let one), .choosing(let other)): one == other
            case (.writing(let one), .writing(let other)): one === other
            case (.idle, _), (.choosing, _), (.writing, _): false
            }
        }
    }

    /// What the host does with comments.
    struct Host {
        var add: (NewPreviewComment) async throws -> Int
        var edit: (PreviewCommentRef, String) async throws -> Void
        var delete: (PreviewCommentRef) async throws -> Void
    }

    private(set) var phase = Phase.idle
    /// The page being commented on, once it's loaded.
    @ObservationIgnored private(set) var reader: PageReader?
    /// The panel, as it is now: the shown page and its size.
    @ObservationIgnored private let shown: () -> (page: PreviewPageRef, size: CommentedSize)?
    @ObservationIgnored private let host: Host
    /// A comment changed on the host: the panel reads them again.
    @ObservationIgnored private let changed: () async -> Void
    /// The last reading of the page, so an earlier one that ends later says nothing.
    @ObservationIgnored private var reading = 0
    /// Where the pointer went while the page was being asked about an earlier place.
    @ObservationIgnored private var hovered: (at: CGPoint, asking: Bool)?

    init(
        host: Host, shown: @escaping () -> (page: PreviewPageRef, size: CommentedSize)?,
        changed: @escaping () async -> Void
    ) {
        self.host = host
        self.shown = shown
        self.changed = changed
    }

    var isActive: Bool {
        switch phase {
        case .idle: false
        case .choosing, .writing: true
        }
    }

    var writing: CommentWriting? {
        switch phase {
        case .writing(let writing): writing
        case .idle, .choosing: nil
        }
    }

    /// The part to outline: the one being chosen, or written about while it's new.
    var outlined: PagePart? {
        switch phase {
        case .idle: nil
        case .choosing(let part): part
        case .writing(let writing): writing.part
        }
    }

    // MARK: Moving between phases

    /// Comment mode on, or off. A change the host won't have is given up, as its row says.
    func toggle() {
        switch phase {
        case .idle: if shown() != nil { phase = .choosing(nil) }
        case .choosing: phase = .idle
        case .writing(let writing):
            if writing.failure != nil { end(writing) }
            Task { await leave() }
        }
    }

    /// Ends whatever goes on: what's written is saved first, and stays open when it can't be. Whether it ended.
    @discardableResult
    func leave() async -> Bool {
        guard await finishWriting() else { return false }
        phase = .idle
        return true
    }

    /// The page is another one: a part of the last means nothing there.
    func pageChanged(_ reader: PageReader?) {
        self.reader = reader
        reading += 1
        hovered = nil
        switch phase {
        case .choosing: phase = .choosing(nil)
        // Its part was the last page's; its text is still being written.
        case .writing(let writing): writing.part = nil
        case .idle: break
        }
    }

    /// Opens a draft to edit.
    func edit(_ comment: PreviewComment, of preview: PreviewID) async {
        guard writing?.number != comment.number, comment.isDraft else { return }
        let choosing = isActive
        guard await finishWriting() else { return }
        phase = .writing(
            CommentWriting(
                PreviewCommentRef(preview: preview, number: comment.number), text: comment.text, host: host,
                changed: changed, thenChooses: choosing))
    }

    /// Deletes a draft, the one being written included.
    func delete(_ of: PreviewCommentRef) async throws {
        if let writing, writing.number == of.number {
            await discard()
        } else {
            try await host.delete(of)
            await changed()
        }
    }

    /// Deletes the comment being written, whether the host has it yet or not. Its row says when the host refuses.
    func discard() async {
        writing?.text = ""
        _ = await finishWriting()
    }

    /// Ends the writing, saved. Whether nothing is being written any more.
    private func finishWriting() async -> Bool {
        do {
            try await settle()
            return true
        } catch {
            return false
        }
    }

    /// Ends the writing as the host is to have it, before it's sent or the panel closes: saved, or deleted when it was
    /// emptied. It stays open, and this throws, when the host doesn't take it.
    @discardableResult
    func settle() async throws -> CommentWriting.Settled {
        guard let writing else { return .nothing }
        let settled = try await writing.settle()
        end(writing)
        return settled
    }

    private func end(_ writing: CommentWriting) {
        // Something else may have begun meanwhile.
        if self.writing === writing { phase = writing.thenChooses ? .choosing(nil) : .idle }
    }

    /// The host's comments, as they are now: one that was sent meanwhile, from another device, isn't written any more.
    func listed(_ comments: [PreviewComment], of preview: PreviewID) {
        guard let writing, writing.preview == preview,
            comments.contains(where: { $0.number == writing.number && !$0.isDraft })
        else { return }
        end(writing)
    }

    // MARK: Choosing

    func point(_ pointing: PagePointing) {
        switch pointing {
        case .over(let point): hover(point)
        case .chose(let point):
            Task {
                guard await finishWriting(), let part = await read({ await $0.part(at: point) }) else { return }
                await write(about: part)
            }
        }
    }

    /// Outlines what's under the pointer. The page is asked once at a time, last about where the pointer is.
    private func hover(_ point: CGPoint?) {
        guard case .choosing = phase else { return }
        guard let point else {
            hovered = nil
            reading += 1
            phase = .choosing(nil)
            return
        }
        let asking = hovered?.asking ?? false
        hovered = (point, true)
        guard !asking else { return }
        Task {
            while let at = hovered?.at {
                let part = await read { await $0.part(at: at) }
                guard case .choosing = phase, hovered != nil else { break }
                if let part, !part.isPosition { phase = .choosing(part) } else { phase = .choosing(nil) }
                if hovered?.at == at { break }
            }
            hovered?.asking = false
        }
    }

    /// Moves the outline with the keys.
    func move(_ step: PageReader.Step) async {
        hovered = nil
        guard let part = await read({ await $0.part(step) }), case .choosing = phase else { return }
        phase = .choosing(part)
    }

    private func read(_ ask: (PageReader) async -> PagePart?) async -> PagePart? {
        guard let reader else { return nil }
        reading += 1
        let mine = reading
        let part = await ask(reader)
        return mine == reading ? part : nil
    }

    private func write(about part: PagePart) async {
        guard let reader, let shown = shown() else { return }
        // Now, as the user sees it: the page may change while they write.
        guard let picture = await reader.picture(of: part), reader === self.reader, case .choosing = phase else {
            return
        }
        let new = CommentWriting.New(
            on: shown.page, key: UUID().uuidString, size: shown.size, target: part.target, picture: picture)
        hovered = nil
        write(CommentWriting(new, part: part, host: host, changed: changed))
    }

    func write(_ writing: CommentWriting) { phase = .writing(writing) }

    // MARK: Keys

    private static let steps: [KeyChord: PageReader.Step] = [
        KeyChord(.down): .next, KeyChord(.up): .previous, KeyChord(.left): .outward, KeyChord(.right): .inward,
    ]

    /// Whether its keys are the panel's now: not while the user typed or clicked elsewhere (`CommentWriting.focused`).
    var hasKeys: Bool {
        switch phase {
        case .idle: false
        case .choosing: true
        case .writing(let writing): writing.focused
        }
    }

    var chords: [KeyChord] {
        switch phase {
        case .idle: []
        case .choosing: Array(Self.steps.keys) + [KeyChord(.return), KeyChord(.escape)]
        case .writing: [KeyChord(.return), KeyChord(.return, [.shift]), KeyChord(.escape)]
        }
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        switch phase {
        case .idle: return false
        case .choosing(let part):
            if let step = Self.steps[chord] {
                Task { await move(step) }
            } else if chord == KeyChord(.escape) {
                phase = .idle
            } else if let part {
                Task { await write(about: part) }
            }
        case .writing:
            if chord == KeyChord(.return, [.shift]) {
                TextEditing.insertNewline()
            } else if chord == KeyChord(.escape), writing?.failure != nil {
                if let writing { end(writing) }
            } else {
                Task { await finishWriting() }
            }
        }
        return true
    }
}

extension PagePart {
    fileprivate var isPosition: Bool {
        switch target {
        case .element: false
        case .position: true
        }
    }
}

/// A comment being written: its text, and what the host has of it.
@MainActor
@Observable
final class CommentWriting {
    /// What a new comment is about.
    struct New {
        let on: PreviewPageRef
        let key: String
        let size: CommentedSize
        let target: Target
        let picture: Data
    }

    /// What the host has of it once it ended.
    enum Settled: Equatable {
        /// It never had any text.
        case nothing
        case kept
        case deleted(PreviewCommentRef)
    }

    /// Whether the host has it.
    private enum Kept {
        case not(New)
        case draft(PreviewCommentRef, text: String)
    }

    var text: String {
        didSet { if text != oldValue { saveSoon() } }
    }
    /// The keyboard is in its field.
    var focused = true
    /// The part it's about, while the page it was chosen on shows; none for a comment that has a pin.
    var part: PagePart?
    /// What it's about, for a new one.
    let target: Target?
    /// Whether choosing goes on after it.
    let thenChooses: Bool
    /// Why the host didn't take it, the last time it was asked.
    private(set) var failure: String?
    private var kept: Kept
    @ObservationIgnored private let host: PreviewCommenting.Host
    @ObservationIgnored private let changed: () async -> Void
    @ObservationIgnored private var soon: Task<Void, Never>?
    @ObservationIgnored private var saving: Task<Void, any Error>?

    /// How long after the last key it's saved.
    static let pause: Duration = .milliseconds(400)

    /// A new one.
    init(
        _ new: New, part: PagePart?, host: PreviewCommenting.Host, changed: @escaping () async -> Void
    ) {
        kept = .not(new)
        target = new.target
        self.part = part
        text = ""
        thenChooses = true
        self.host = host
        self.changed = changed
    }

    /// A draft the host has.
    init(
        _ draft: PreviewCommentRef, text: String, host: PreviewCommenting.Host, changed: @escaping () async -> Void,
        thenChooses: Bool
    ) {
        kept = .draft(draft, text: text)
        target = nil
        self.text = text
        self.thenChooses = thenChooses
        self.host = host
        self.changed = changed
    }

    /// The preview it's on.
    var preview: PreviewID {
        switch kept {
        case .not(let new): new.on.revision.preview
        case .draft(let of, _): of.preview
        }
    }

    /// Its number, once the host has it.
    var number: Int? {
        switch kept {
        case .not: nil
        case .draft(let of, _): of.number
        }
    }

    private var trimmed: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    private func saveSoon() {
        soon?.cancel()
        soon = Task { [weak self] in
            try? await Task.sleep(for: Self.pause)
            guard !Task.isCancelled else { return }
            try? await self?.save()
        }
    }

    /// Gives the host the text as it is now. One left empty is as it was: it may be on its way to another text.
    func save() async throws {
        soon?.cancel()
        // One request at a time, in order; the text may have changed meanwhile.
        while let saving { _ = await saving.result }
        let text = trimmed
        guard !text.isEmpty else { return }
        let request: () async throws -> Kept
        switch kept {
        case .not(let new):
            request = { [host] in
                let comment = NewPreviewComment(
                    on: new.on, key: new.key, size: new.size, target: new.target, text: text, picture: new.picture)
                let number = try await host.add(comment)
                return .draft(PreviewCommentRef(preview: new.on.revision.preview, number: number), text: text)
            }
        case .draft(_, text): return
        case .draft(let of, _):
            request = { [host] in
                try await host.edit(of, text)
                return .draft(of, text: text)
            }
        }
        try await run {
            self.kept = try await request()
            self.failure = nil
        }
        await changed()
    }

    /// Gives the host the text as it ends: saved, or deleted when it's empty. Throws when the host didn't take it, and says
    /// why (`failure`).
    @discardableResult
    func settle() async throws -> Settled {
        repeat { try await save() } while !trimmed.isEmpty && !isSaved
        switch kept {
        case .not: return .nothing
        case .draft(let of, _):
            guard trimmed.isEmpty else { return .kept }
            try await run { try await self.host.delete(of) }
            await changed()
            return .deleted(of)
        }
    }

    private var isSaved: Bool {
        switch kept {
        case .not: false
        case .draft(_, let text): text == trimmed
        }
    }

    private func run(_ request: @escaping @MainActor () async throws -> Void) async throws {
        let task = Task { try await request() }
        saving = task
        defer { saving = nil }
        do { try await task.value } catch {
            failure = String(describing: error)
            throw error
        }
    }
}
