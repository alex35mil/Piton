import Foundation

/// What the host answered to a request that changes a draft: what became of it, and the host's count of draft changes
/// then. A session list has such a count too (`SessionList.draftRevision`), so which of the two is newer never depends on
/// a clock.
public struct DraftAnswer: Sendable, Equatable {
    public enum Now: Sendable, Equatable {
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

/// The host's answers that the session list doesn't have yet. A list that began to build before a save can come after its
/// answer, with the older text or none: the answers go over it, so no draft ever goes back.
struct DraftAnswers {
    /// The connection they came over: a new one starts with none, since its first list is built after them all, and the
    /// host may have started counting again.
    let connection: String?
    /// Those newer than the last list, oldest first.
    private var answers: [DraftAnswer] = []
    /// The last list's count.
    private var listed: UInt64 = 0

    init(connection: String? = nil) {
        self.connection = connection
    }

    /// Takes `answer`; false when the list shown has it already, or something newer.
    mutating func take(_ answer: DraftAnswer) -> Bool {
        guard answer.revision > listed else { return false }
        // Two requests' replies can be handled out of order.
        let place = answers.firstIndex { $0.revision > answer.revision } ?? answers.endIndex
        answers.insert(answer, at: place)
        return true
    }

    /// A new list with the host's changes up to `revision`: the answers it has go.
    mutating func list(at revision: UInt64) {
        listed = revision
        answers.removeAll { $0.revision <= revision }
    }

    /// Puts the answers over a list's drafts.
    func put(over sessions: inout [SessionEntry], drafts: inout [Draft], chats: inout [ChatEntry]) {
        for answer in answers {
            switch answer.now {
            case .kept(let draft):
                switch draft.target {
                case .session(let session):
                    drafts.removeAll { $0.key == draft.key }
                    Self.change(&sessions, &chats) { if $0.key == session { $0.draft = SessionDraft(draft) } }
                case .newSession:
                    // A session made from it has it now: a draft only ever goes that way.
                    let submitted = (sessions + chats.compactMap(\.session)).contains { $0.draft?.key == draft.key }
                    guard !submitted else { continue }
                    drafts.removeAll { $0.key == draft.key }
                    // Newest first, as the host lists them.
                    let place = drafts.firstIndex { $0.updatedAt < draft.updatedAt } ?? drafts.endIndex
                    drafts.insert(draft, at: place)
                }
            case .gone(let key, let session):
                drafts.removeAll { $0.key == key }
                Self.change(&sessions, &chats) { entry in
                    guard let draft = entry.draft else { return }
                    if draft.key == key || entry.key == session { entry.draft = nil }
                }
            }
        }
    }

    private static func change(
        _ sessions: inout [SessionEntry], _ chats: inout [ChatEntry], _ change: (inout SessionEntry) -> Void
    ) {
        for index in sessions.indices { change(&sessions[index]) }
        for index in chats.indices {
            guard var session = chats[index].session else { continue }
            change(&session)
            chats[index].session = session
        }
    }
}
