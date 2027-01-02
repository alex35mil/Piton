import Foundation

/// What became of a draft, and the host's count of draft changes then: its answer to a request that changes one, and the
/// `draft` line every app gets for each change. Which of two copies is newer never depends on a clock.
public struct DraftAnswer: Sendable, Hashable {
    public enum Now: Sendable, Hashable {
        /// As the host keeps it.
        case kept(Draft)
        /// There's none under `draft` any more; with `session`, that session's box has none at all.
        case gone(draft: String?, session: SessionKey?)
    }

    public let now: Now
    public let revision: UInt64

    public init(_ now: Now, revision: UInt64) {
        self.now = now
        self.revision = revision
    }

    /// The answer in a request's `reply`; nil when it says nothing about a draft (a chat's first message, a trust
    /// question).
    init?(reply: JSON) throws {
        guard let revision = reply["revision"]?.uint64 else { return nil }
        if let gone = reply["gone"] {
            now = .gone(draft: gone["draft"]?.string, session: gone["session"]?.uint64)
        } else if let draft = reply["draft"] {
            now = .kept(try draft.decode(Draft.self))
        } else {
            return nil
        }
        self.revision = revision
    }
}

/// Every draft as the host has it: all of them as it sent them, with each change since, and its answers that are ahead of
/// those on top. The lines come complete and in order, but a reply can be handled before or after the line of the same change:
/// its count says which is newer, so no draft ever goes back.
struct HostDrafts {
    /// The connection they came over: the host may have started counting again, so another one's say nothing here.
    let connection: String?
    /// As of `revision`. A new connection's are the earlier one's until its first line.
    private var sent: [Draft]
    private var revision: UInt64 = 0
    /// Those newer than `sent`, oldest first.
    private var answers: [DraftAnswer] = []

    init(connection: String? = nil, showing drafts: [Draft] = []) {
        self.connection = connection
        sent = drafts
    }

    /// Takes the answer to a request; false when what was sent has it already, or something newer.
    mutating func take(_ answer: DraftAnswer) -> Bool {
        guard answer.revision > revision else { return false }
        // Two requests' replies can be handled out of order.
        let place = answers.firstIndex { $0.revision > answer.revision } ?? answers.endIndex
        answers.insert(answer, at: place)
        return true
    }

    /// The host sent all of them.
    mutating func receive(_ all: DraftList) {
        sent = all.drafts
        reach(all.revision)
    }

    /// The host sent its next change.
    mutating func receive(_ change: DraftAnswer) {
        Self.apply(change, to: &sent)
        reach(change.revision)
    }

    private mutating func reach(_ revision: UInt64) {
        self.revision = revision
        answers.removeAll { $0.revision <= revision }
    }

    /// What they are now.
    var drafts: [Draft] {
        answers.reduce(into: sent) { drafts, answer in Self.apply(answer, to: &drafts) }
    }

    private static func apply(_ answer: DraftAnswer, to drafts: inout [Draft]) {
        switch answer.now {
        case .kept(let draft):
            // A session has one: another device's under another key goes.
            drafts.removeAll { $0.key == draft.key || ($0.session != nil && $0.session == draft.session) }
            drafts.append(draft)
        case .gone(let key, let session):
            drafts.removeAll { $0.key == key || ($0.session != nil && $0.session == session) }
        }
    }
}
