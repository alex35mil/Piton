import Foundation

/// What the user did with a notification.
public enum NotificationResponse: Sendable, Hashable {
    /// Tapped it.
    case tapped
    /// Typed into its text action.
    case text(String)
    case yes
    case no
}

/// What the app does about it.
public enum NotificationReply: Sendable, Hashable {
    /// Shows the session.
    case open(ShownSession)
    case send(ShownSession, text: String)
    case answer(ShownSession, dialog: String, DialogAnswer)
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
        case (.tapped, _):
            self = .open(session)
        case (.text(let text), .reply):
            let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
            self = text.isEmpty ? .nothing : .send(session, text: text)
        case (.text(let text), .answer(let dialog)):
            self = .answer(session, dialog: dialog, .value(text))
        case (.yes, .confirm(let dialog)):
            self = .answer(session, dialog: dialog, .confirmed(true))
        case (.no, .confirm(let dialog)):
            self = .answer(session, dialog: dialog, .confirmed(false))
        case (.text, .confirm), (.text, .open), (.yes, .reply), (.yes, .answer), (.yes, .open), (.no, .reply),
            (.no, .answer), (.no, .open):
            self = .nothing
        }
    }
}
