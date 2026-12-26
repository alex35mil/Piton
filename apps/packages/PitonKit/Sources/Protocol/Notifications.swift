import Foundation

// Notifications: a device's push address, and what a push carries.
// Mirrored from the daemon (`cli/src/notifications/`): see `Protocol.swift`.

/// Which of Apple's push services this build's token is for.
public enum PushEnvironment: String, Codable, Sendable, Hashable {
    /// Installed from a Mac.
    case development
    /// TestFlight.
    case production

    /// The environment a build was signed for, from its embedded provisioning profile (a signed plist: its text is in it
    /// as is). TestFlight's builds have none.
    public init(provisioningProfile: Data?) {
        guard let provisioningProfile else {
            self = .production
            return
        }
        let text = String(decoding: provisioningProfile, as: UTF8.self)
        // The Mac's key has a prefix: `com.apple.developer.aps-environment`.
        let value = text.range(of: "aps-environment</key>").map { text[$0.upperBound...].prefix(80) }
        self = value?.contains("<string>production</string>") == true ? .production : .development
    }
}

/// Where Apple reaches this device's app.
public struct PushAddress: Codable, Sendable, Hashable {
    public let token: String
    /// The app's bundle ID.
    public let topic: String
    public let environment: PushEnvironment

    public init(token: Data, topic: String, environment: PushEnvironment) {
        self.token = token.map { String(format: "%02x", $0) }.joined()
        self.topic = topic
        self.environment = environment
    }

    var json: JSON {
        .object([
            "token": .string(token), "topic": .string(topic), "environment": .string(environment.rawValue),
        ])
    }
}

/// What the host says when this device registers, on every connection.
public struct Registered: Decodable, Sendable, Hashable {
    /// The unread sessions whose notification still stands.
    public let open: Set<SessionKey>
    /// The number for the app's icon, which a push may have changed since the app last heard it.
    public let badge: Int
}

/// What the host asks this Mac app to do with notifications itself: nothing of it left the connection.
public enum LocalNotification: Decodable, Sendable, Hashable {
    /// Show one, while push isn't in use.
    case show(Shown)
    /// Take back `session`'s, shown up to `at` (Unix ms): its question closed.
    case handled(host: String, session: SessionKey, at: UInt64)

    public struct Shown: Decodable, Sendable, Hashable {
        public let title: String
        public let subtitle: String
        public let body: String
        /// What a tap or a reply acts on, as a push carries it (`PushPayload`).
        public let payload: JSON
    }

    private enum CodingKeys: String, CodingKey {
        case kind, host, session, at
    }

    private enum Kind: String, Decodable {
        case show, handled
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self =
            switch try container.decode(Kind.self, forKey: .kind) {
            case .show: .show(try Shown(from: decoder))
            case .handled:
                .handled(
                    host: try container.decode(String.self, forKey: .host),
                    session: try container.decode(SessionKey.self, forKey: .session),
                    at: try container.decode(UInt64.self, forKey: .at))
            }
    }
}

/// What Piton put in a push, beside what iOS shows.
public enum PushPayload: Decodable, Sendable, Hashable {
    case show(ShownNotification)
    /// The user dealt with `session` elsewhere: its notifications up to `at` (Unix ms) can go, and the app's icon counts
    /// `badge` from now on.
    case handled(host: String, session: SessionKey, at: UInt64, badge: Int)

    private enum CodingKeys: String, CodingKey {
        case kind, host, session, at, badge
    }

    private enum Kind: String, Decodable {
        case show, handled
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .kind) {
        case .show:
            self = .show(try ShownNotification(from: decoder))
        case .handled:
            self = .handled(
                host: try container.decode(String.self, forKey: .host),
                session: try container.decode(SessionKey.self, forKey: .session),
                at: try container.decode(UInt64.self, forKey: .at),
                badge: try container.decode(Int.self, forKey: .badge))
        }
    }

    /// The payload in a notification's `userInfo`; nil for one that isn't Piton's.
    public init?(userInfo: [AnyHashable: Any]) {
        guard let piton = userInfo["piton"], JSONSerialization.isValidJSONObject(piton),
            let data = try? JSONSerialization.data(withJSONObject: piton),
            let payload = try? JSONDecoder().decode(PushPayload.self, from: data)
        else { return nil }
        self = payload
    }
}

/// A notification the device shows: which session it's about and what the user can do from it.
public struct ShownNotification: Decodable, Sendable, Hashable {
    /// The host's identity (`DaemonState.hostID`).
    public let host: String
    public let session: SessionKey
    /// The chat the session is, where a reply goes.
    public let chat: ChatID?
    /// Unix milliseconds.
    public let at: UInt64
    public let action: Action

    public enum Action: Sendable, Hashable {
        /// Send the session a message.
        case reply
        /// Say yes to a question.
        case approve(question: String)
        /// Only in the app.
        case open

        /// The buttons it's shown with, as the app registered them: the relay names a push's the same.
        var category: String {
            switch self {
            case .reply: "reply"
            case .approve: "approve"
            case .open: "open"
            }
        }
    }
}

extension ShownNotification.Action: Decodable {
    private enum CodingKeys: String, CodingKey {
        case kind, question
    }

    private enum Kind: String, Decodable {
        case reply, approve, open
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self =
            switch try container.decode(Kind.self, forKey: .kind) {
            case .reply: .reply
            case .approve: .approve(question: try container.decode(String.self, forKey: .question))
            case .open: .open
            }
    }
}
