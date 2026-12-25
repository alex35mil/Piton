import Foundation

/// What the user did with a notification.
public enum NotificationResponse: Sendable, Hashable {
    /// Tapped it.
    case tapped
    /// Typed into its text action.
    case text(String)
    case yes
    case goToChat
}

/// What the app does about it.
public enum NotificationReply: Sendable, Hashable {
    /// Shows the session.
    case open(ShownSession)
    case send(ShownSession, text: String)
    /// Says yes to a question. The host knows what that gives.
    case approve(ShownSession, question: String)
    /// It's from a host this app no longer connects to: nothing can be sent or shown.
    case otherHost
    /// Nothing: an empty reply, or an action its notification doesn't have.
    case nothing

    /// A session as the app shows it: itself, or the chat it runs.
    public enum ShownSession: Sendable, Hashable {
        case session(SessionKey)
        case chat(ChatID, session: SessionKey)

        public var key: SessionKey {
            switch self {
            case .session(let key), .chat(_, let key): key
            }
        }
    }

    /// `host` is the one this app registered with.
    public init(_ notification: ShownNotification, _ response: NotificationResponse, host: String?) {
        guard notification.host == host else {
            self = .otherHost
            return
        }
        let session: ShownSession =
            notification.chat.map { .chat($0, session: notification.session) } ?? .session(notification.session)
        switch (response, notification.action) {
        case (.tapped, _), (.goToChat, _):
            self = .open(session)
        case (.text(let text), .reply):
            let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
            self = text.isEmpty ? .nothing : .send(session, text: text)
        case (.yes, .approve(let question)):
            self = .approve(session, question: question)
        case (.text, .approve), (.text, .open), (.yes, .reply), (.yes, .open):
            self = .nothing
        }
    }
}
