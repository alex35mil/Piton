import Foundation

/// The Review Panel of one session: which of its previews it shows, in which revision and variant, at which size, and
/// whether the user gave it the whole window. What's shown changes only when the user moves; a newer revision is offered
/// (`newer`), never switched to.
public struct PreviewPanel: Sendable, Hashable {
    /// What it was opened on.
    public enum Wanted: Sendable, Hashable {
        /// The revision shown last.
        case newest
        case revision(PreviewRevisionRef)
    }

    /// What it shows, once the session's previews are here.
    public struct Shown: Sendable, Hashable {
        public let preview: Preview
        public let revision: PreviewRevision
        /// The variant's place in the revision.
        public let variant: Int

        public var page: PreviewPageRef {
            PreviewPageRef(
                revision: PreviewRevisionRef(preview: preview.id, revision: revision.number), variant: variant)
        }
    }

    public enum State: Sendable, Hashable {
        case loading(Wanted)
        /// The previews couldn't be read, and why.
        case failed(Wanted, String)
        /// What it was opened on isn't kept any more.
        case gone
        case showing(Shown)
    }

    /// What the user asked for; where it doesn't fit beside the conversation, it takes the whole window anyway.
    public enum Place: Sendable, Hashable {
        case beside
        case wholeWindow

        public var toggled: Place {
            switch self {
            case .beside: .wholeWindow
            case .wholeWindow: .beside
            }
        }
    }

    public let session: SessionKey
    public private(set) var state: State
    /// The session's, oldest first.
    public private(set) var previews: [Preview] = []
    public var size = PreviewSize.panel
    public var place = Place.beside

    public init(session: SessionKey, _ wanted: Wanted) {
        self.session = session
        state = .loading(wanted)
    }

    /// Opened again, on something else: at once when it's here already.
    public mutating func open(_ wanted: Wanted) {
        if let shown = resolve(wanted) { state = .showing(shown) } else { state = .loading(wanted) }
    }

    /// The session's previews as the host has them now. What's shown stays, unless it's gone.
    public mutating func loaded(_ previews: [Preview]) {
        self.previews = previews
        switch state {
        case .loading(let wanted), .failed(let wanted, _):
            state = resolve(wanted).map(State.showing) ?? .gone
        case .showing(let shown):
            state = resolve(shown.page).map(State.showing) ?? .gone
        case .gone: break
        }
    }

    /// The previews couldn't be read: said only when nothing is shown yet.
    public mutating func failed(_ message: String) {
        switch state {
        case .loading(let wanted), .failed(let wanted, _): state = .failed(wanted, message)
        case .showing, .gone: break
        }
    }

    public var shown: Shown? {
        switch state {
        case .showing(let shown): shown
        case .loading, .failed, .gone: nil
        }
    }

    /// The shown preview's newest revision, while an older one is shown.
    public var newer: PreviewRevision? {
        guard let shown, let last = shown.preview.revisions.last, last.number > shown.revision.number else {
            return nil
        }
        return last
    }

    // MARK: Moves

    /// A step the keys and the bar make.
    public enum Move: Sendable, Hashable {
        /// To the next or previous variant, wrapping.
        case variant(Int)
        /// To a newer (positive) or older revision, stopping at the ends.
        case revision(Int)
        /// To the next or previous preview, wrapping, on its newest revision.
        case preview(Int)
    }

    /// Where `move` goes; nil when there's nowhere else.
    public func after(_ move: Move) -> Shown? {
        guard let shown else { return nil }
        switch move {
        case .variant(let by):
            let count = shown.revision.variants.count
            guard count > 1 else { return nil }
            return Shown(
                preview: shown.preview, revision: shown.revision,
                variant: Self.wrapped(shown.variant + by, count))
        case .revision(let by):
            let revisions = shown.preview.revisions
            guard let at = revisions.firstIndex(where: { $0.number == shown.revision.number }),
                revisions.indices.contains(at + by)
            else { return nil }
            return on(revisions[at + by], of: shown.preview, like: shown)
        case .preview(let by):
            guard previews.count > 1, let at = previews.firstIndex(where: { $0.id == shown.preview.id }) else {
                return nil
            }
            return latest(of: previews[Self.wrapped(at + by, previews.count)].id)
        }
    }

    public mutating func make(_ move: Move) {
        if let shown = after(move) { state = .showing(shown) }
    }

    /// Shows a variant of the shown revision, by its place.
    public mutating func show(variant: Int) {
        guard let shown, shown.revision.variants.indices.contains(variant) else { return }
        state = .showing(Shown(preview: shown.preview, revision: shown.revision, variant: variant))
    }

    /// Shows a revision of the shown preview, on the variant of the same name when it has one.
    public mutating func show(revision number: Int) {
        guard let shown, let revision = shown.preview.revisions.first(where: { $0.number == number }) else { return }
        state = .showing(on(revision, of: shown.preview, like: shown))
    }

    /// Shows another preview, on its newest revision.
    public mutating func show(preview: PreviewID) {
        if let shown = latest(of: preview) { state = .showing(shown) }
    }

    private func on(_ revision: PreviewRevision, of preview: Preview, like shown: Shown) -> Shown {
        let name = shown.revision.variants[shown.variant].name
        return Shown(
            preview: preview, revision: revision, variant: revision.variants.firstIndex { $0.name == name } ?? 0)
    }

    private static func wrapped(_ index: Int, _ count: Int) -> Int { ((index % count) + count) % count }

    // MARK: Finding what's wanted

    private func resolve(_ wanted: Wanted) -> Shown? {
        switch wanted {
        case .newest:
            return previews.max { ($0.revisions.last?.at ?? 0, $0.id) < ($1.revisions.last?.at ?? 0, $1.id) }
                .flatMap { latest(of: $0.id) }
        case .revision(let ref): return resolve(PreviewPageRef(revision: ref, variant: 0))
        }
    }

    /// The newest revision of a preview.
    private func latest(of id: PreviewID) -> Shown? {
        guard let preview = previews.first(where: { $0.id == id }), let revision = preview.revisions.last else {
            return nil
        }
        return Shown(preview: preview, revision: revision, variant: 0)
    }

    private func resolve(_ page: PreviewPageRef) -> Shown? {
        guard let preview = previews.first(where: { $0.id == page.revision.preview }),
            let revision = preview.revisions.first(where: { $0.number == page.revision.revision }),
            revision.variants.indices.contains(page.variant)
        else { return nil }
        return Shown(preview: preview, revision: revision, variant: page.variant)
    }
}

/// How the conversation and the Review Panel beside it share the room: the conversation is a column as wide as the user
/// made it, and the panel has all the rest.
public struct PreviewPanelSplit: Sendable, Hashable {
    public let conversation: Double
    public let panel: Double

    /// The conversation's width until the user changes it.
    public static let standard: Double = 400
    /// The least the panel takes.
    public static let minimumPanel: Double = 360
    /// What a key adds to the panel or takes from it.
    public static let step: Double = 80

    /// In `room`, with the conversation `wanted` wide as far as its `column` and the panel's least allow; nil when the panel
    /// doesn't fit beside it.
    public init?(_ wanted: Double, in room: Double, column: ClosedRange<Double>) {
        let most = room - Self.minimumPanel
        guard most >= column.lowerBound else { return nil }
        conversation = min(max(wanted, column.lowerBound), column.upperBound, most)
        panel = room - conversation
    }
}
