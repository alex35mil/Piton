import Foundation

/// What the host has for the key of a new session's box: what the open box follows.
public enum NewSessionDraft: Sendable, Equatable {
    /// Still unsent, or submitted to a session the list doesn't have yet.
    case draft(Draft)
    /// Submitted, here or on another device: the session it created.
    case session(SessionKey)
    /// Emptied, deleted, or taken by a parent's chat.
    case none
}

extension PromptDraft {
    /// A new session's box follows what the host has. Submitted, it's that session now: its key, to open. Gone from
    /// here, the box empties and keeps its project and choices.
    public func follow(_ host: NewSessionDraft, images: DraftImages) -> SessionKey? {
        switch host {
        case .draft(let draft):
            followTarget(draft.target)
            follow(draft.text)
            images.follow(draft.images)
            return nil
        case .session(let key): return key
        case .none:
            follow(nil)
            images.follow(nil)
            return nil
        }
    }
}
