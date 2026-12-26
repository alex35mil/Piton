import Foundation

/// A message the user sent that its conversation doesn't show yet: drawn where it will land, until it does
/// (`docs/design.md`, "Lost replies"). Unsent, it waits in the outbox (`UnsentWork`) for the daemon to take it; landing,
/// the daemon took it and the session's view hasn't shown it yet.
public struct PendingMessage: Sendable, Equatable, Identifiable {
    public let message: Store.Outgoing
    public let stage: Stage
    /// Its text as Markdown, as a sent message's (`UserDisplay`); nil when it has none.
    public let markdown: MarkdownDocument?

    public var id: String { message.id }

    public enum Stage: Sendable, Equatable {
        /// In the outbox: on its way to the daemon, or refused (`Store.Outgoing.state`).
        case unsent
        /// The daemon took it: its item or queue entry is on its way into the session's view.
        case landing
    }
}

/// A message the daemon took, until its session's view shows it.
struct LandingMessage: Sendable, Equatable {
    let message: Store.Outgoing
    /// The view's point whose state shows it: arriving, or landed.
    let at: ResumePoint

    /// Whether `model` shows it, or never will: its user item or queue entry carries its id; or the model reached its
    /// point and doesn't list it as arriving (pi took it as a command, or the view rebuilt without it); or the model is
    /// of another view (pi started again).
    func landed(in model: SessionModel) -> Bool {
        guard let point = model.resumePoint else { return false }
        guard point.view == at.view else { return true }
        if model.shows(sent: message.id) { return true }
        guard point.seq >= at.seq, let state = model.state else { return false }
        return !state.arriving.contains(message.id)
    }
}

extension SessionModel {
    /// Whether the conversation shows the message sent as `id`: a user item or queue entry tagged with it. The view's
    /// changes can come before the daemon's reply to the send, so a message still in the outbox may show already.
    func shows(sent id: String) -> Bool {
        let item = items.contains { item in
            switch item {
            case .user(let user): user.messageID == id
            case .assistant, .tool, .summary, .notice, .run, .other, .rotation, .carryOver, .agentMessage: false
            }
        }
        return item || (state?.queue.messages.contains { $0.messageIDs.contains(id) } ?? false)
    }
}

/// The messages the daemon took that their sessions' views don't show yet, by session, oldest first.
struct LandingMessages: Sendable, Equatable {
    private(set) var bySession: [SessionKey: [LandingMessage]] = [:]

    /// The daemon took `message` for `session` (a chat's may be its newer session), shown from `at`.
    mutating func took(_ message: Store.Outgoing, session: SessionKey, at: ResumePoint) {
        bySession[session, default: []].append(LandingMessage(message: message, at: at))
    }

    /// Drops what `model` shows, or never will. Returns whether any went.
    mutating func settle(with model: SessionModel) -> Bool {
        guard let landing = bySession[model.session] else { return false }
        let left = landing.filter { !$0.landed(in: model) }
        guard left.count != landing.count else { return false }
        bySession[model.session] = left.isEmpty ? nil : left
        return true
    }

    /// The session went: nothing of it lands.
    mutating func forget(_ session: SessionKey) {
        bySession[session] = nil
    }

    func messages(for session: SessionKey) -> [Store.Outgoing] {
        bySession[session]?.map(\.message) ?? []
    }
}
