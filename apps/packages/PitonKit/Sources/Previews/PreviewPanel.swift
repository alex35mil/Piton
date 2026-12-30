import Foundation

/// The Review Panel of one session: which of its previews it shows, in which revision and variant, at which size, and
/// whether the user gave it the whole window. A new revision of the shown preview takes the shown one's place as it arrives,
/// unless that would interrupt the user: they're commenting, the shown revision has comments they haven't sent, or they went
/// to an older one themselves (`Following`). Then it's only offered (`newer`). Nothing else but the user changes what's shown.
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

    /// What becomes of the shown revision as a newer one arrives.
    public enum Following: Sendable, Hashable {
        /// The newer one takes its place, unless that interrupts a comment.
        case newest
        /// It stays: the user went to it, and it's an older one.
        case older
        /// The user opened it from a list that may be old: the next one says which of the two it is.
        case opened
    }

    public enum State: Sendable, Hashable {
        case loading(Wanted)
        /// The previews couldn't be read, and why.
        case failed(Wanted, String)
        /// What it was opened on isn't kept any more.
        case gone
        case showing(Shown, Following)
    }

    /// Where it is in the window. Whether there's room beside the conversation is `PreviewPanelSplit`'s to say.
    public enum Place: Sendable, Hashable {
        /// Beside the conversation, and out of sight while there's no room for it there.
        case beside
        /// Over the whole window, as the user asked: it stays there, whatever room there is.
        case wholeWindow
        /// Over the whole window, since the user opened it where there was no room beside the conversation: it goes there as soon
        /// as there is.
        case untilRoom

        /// Where it's opened.
        public init(opened hasRoom: Bool) { self = hasRoom ? .beside : .untilRoom }

        /// Whether it's on screen.
        public func shows(_ hasRoom: Bool) -> Bool {
            switch self {
            case .beside: hasRoom
            case .wholeWindow, .untilRoom: true
            }
        }

        /// Whether it's over all of the window, while it's on screen.
        public var covers: Bool {
            switch self {
            case .beside: false
            case .wholeWindow, .untilRoom: true
            }
        }

        /// Room beside the conversation came or went.
        public func measured(_ hasRoom: Bool) -> Place {
            switch self {
            case .beside, .wholeWindow: self
            case .untilRoom: hasRoom ? .beside : .untilRoom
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
        guard let shown = resolve(wanted) else {
            state = .loading(wanted)
            return
        }
        switch wanted {
        case .newest: state = .showing(shown, .newest)
        case .revision: state = .showing(shown, .opened)
        }
    }

    /// The session's previews as the host has them now, while the user chooses a part or writes a comment (`commenting`) or
    /// doesn't. A revision that wasn't in the last ones is shown, unless that interrupts the user; one that was only offered
    /// stays so, whatever kept it from being shown.
    public mutating func loaded(_ previews: [Preview], commenting: Bool) {
        self.previews = previews
        switch state {
        case .loading(let wanted), .failed(let wanted, _):
            state = resolve(wanted).map(Self.landed) ?? .gone
        case .showing(let last, let following):
            guard let shown = resolve(last.page) else {
                state = .gone
                return
            }
            switch following {
            case .opened: state = Self.landed(on: shown)
            case .older: state = .showing(shown, .older)
            case .newest:
                let arrived = Self.arrived(in: shown.preview, since: last.preview)
                if let arrived, !commenting, !Self.hasDrafts(shown) {
                    state = .showing(on(arrived, of: shown.preview, like: shown), .newest)
                } else {
                    state = .showing(shown, .newest)
                }
            }
        case .gone: break
        }
    }

    /// The newest revision, when `last` didn't have it.
    private static func arrived(in preview: Preview, since last: Preview) -> PreviewRevision? {
        guard let newest = preview.revisions.last, newest.number > last.revisions.last?.number ?? 0 else { return nil }
        return newest
    }

    /// Whether the shown revision, any variant of it, has comments that aren't sent.
    private static func hasDrafts(_ shown: Shown) -> Bool {
        shown.preview.comments.contains { $0.isDraft && $0.revision == shown.revision.number }
    }

    /// Showing what the user went to, in previews that are current.
    private static func landed(on shown: Shown) -> State {
        .showing(shown, shown.revision.number == shown.preview.revisions.last?.number ? .newest : .older)
    }

    /// The user goes to `shown`. On the same revision, what becomes of it stays as it was.
    private mutating func go(to shown: Shown) {
        switch state {
        case .showing(let last, let following) where last.page.revision == shown.page.revision:
            state = .showing(shown, following)
        case .showing, .loading, .failed, .gone: state = Self.landed(on: shown)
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
        case .showing(let shown, _): shown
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
        if let shown = after(move) { go(to: shown) }
    }

    /// Shows a variant of the shown revision, by its place.
    public mutating func show(variant: Int) {
        guard let shown, shown.revision.variants.indices.contains(variant) else { return }
        go(to: Shown(preview: shown.preview, revision: shown.revision, variant: variant))
    }

    /// Shows a revision of the shown preview, on the variant of the same name when it has one.
    public mutating func show(revision number: Int) {
        guard let shown, let revision = shown.preview.revisions.first(where: { $0.number == number }) else { return }
        go(to: on(revision, of: shown.preview, like: shown))
    }

    /// Shows another preview, on its newest revision.
    public mutating func show(preview: PreviewID) {
        if let shown = latest(of: preview) { go(to: shown) }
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

/// How the conversation and the Review Panel beside it share the room. The conversation keeps the width it has without the panel,
/// and the panel has all the rest. Without room for that, the panel gives way first, then the conversation, then the panel
/// again. Every number of it is here; a conversation's width is its column's, as `max_width` is.
public struct PreviewPanelSplit: Sendable, Hashable {
    public let conversation: Double
    public let panel: Double
    /// The widest the conversation gets.
    private let most: Double

    /// The panel gives way down to this before the conversation does.
    public static let goodPanel: Double = 600
    /// The conversation gives way down to this before the panel does again.
    public static let leastConversation: Double = 560
    /// The least the panel takes.
    public static let leastPanel: Double = 360
    /// What a key adds to the panel or takes from it.
    public static let step: Double = 80

    /// How the user left the two, once they resized them. Both, so that a panel made smaller than a good one stays so, while a
    /// smaller window still takes from the panel first.
    public struct Chosen: Sendable, Hashable {
        public let conversation: Double
        public let panel: Double

        public init(conversation: Double, panel: Double) {
            self.conversation = conversation
            self.panel = panel
        }
    }

    /// In `room`, with the conversation `own` points wide without the panel and never wider than `most`; nil when they don't fit
    /// beside each other.
    public init?(in room: Double, own: Double, most: Double, chosen: Chosen?) {
        let wanted = min(chosen?.conversation ?? own, most)
        let good = min(chosen?.panel ?? Self.goodPanel, Self.goodPanel)
        conversation = max(min(wanted, room - good), min(wanted, Self.leastConversation))
        panel = room - conversation
        self.most = most
        guard panel >= Self.leastPanel else { return nil }
    }

    /// The two with the conversation resized to `width`, as far as both allow.
    public func resized(to width: Double) -> Chosen {
        let room = conversation + panel
        let least = min(Self.leastConversation, conversation)
        let resized = max(min(width, most, room - Self.leastPanel), least)
        return Chosen(conversation: resized, panel: room - resized)
    }
}
