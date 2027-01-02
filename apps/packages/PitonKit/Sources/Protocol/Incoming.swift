import Foundation

// Lines the daemon sends on a `view` connection: snapshots, changes, history, replies, the session list.
// Mirrored from the daemon: see `Protocol.swift`.

/// A session view's identity: a `seq` means something only in the view that gave it. A session's view is new whenever its
/// pi starts (a launch, a resume, a daemon restart).
public typealias ViewID = UInt64

/// A copy of a session view: the view it's of, and the last change it has. Sent as `session.watch`'s `from` to be
/// caught up.
public struct ResumePoint: Sendable, Hashable {
    public let view: ViewID
    public let seq: UInt64

    public init(view: ViewID, seq: UInt64) {
        self.view = view
        self.seq = seq
    }
}

public struct Snapshot: Decodable, Sendable, Hashable {
    public let session: SessionKey
    public let view: ViewID
    public let seq: UInt64
    public let items: [Item]
    public let hasMore: Bool
    /// The first id the view numbers its items from: where an older page starts when the snapshot has no items (a
    /// chat's new session before its first message, with earlier sessions before it).
    public let firstID: ItemID
    /// Absent until the daemon has published the session's state.
    public let state: ViewState?

    enum CodingKeys: String, CodingKey {
        case session, view, seq, items, state
        case hasMore = "has_more"
        case firstID = "first_id"
    }
}

/// What a watcher coming back with a copy of the view gets instead of the changes it missed: the items changed since its
/// `seq`, in their final form and in conversation order, and the state now. `seq` is the view's now.
public struct CatchUp: Decodable, Sendable, Hashable {
    public let session: SessionKey
    public let view: ViewID
    public let seq: UInt64
    public let items: [Item]
    public let state: ViewState?
}

public struct ChangeLine: Decodable, Sendable, Hashable {
    public let session: SessionKey
    public let seq: UInt64
    public let change: Change
}

/// The daemon's id for an image in a session. Items and tool outputs carry `{"type": "image", "image": <id>,
/// "mime_type"}` instead of image data; `session.image` returns the data.
public typealias ImageID = UInt64

/// An image's data (`session.image`).
public struct ImageData: Codable, Sendable, Hashable {
    public let mimeType: String?
    /// pi's base64 data.
    public let data: String

    enum CodingKeys: String, CodingKey {
        case data
        case mimeType = "mime_type"
    }

    /// The decoded bytes; nil when the data isn't valid base64.
    public var bytes: Data? { Data(base64Encoded: data) }
}

/// A page of a conversation's older items (`conversation.history`): the items before the one asked from, oldest
/// first, and whether older ones remain.
public struct ConversationHistory: Codable, Sendable, Hashable {
    public let items: [Item]
    public let hasMore: Bool

    enum CodingKeys: String, CodingKey {
        case items
        case hasMore = "has_more"
    }
}

/// A request id: the client sends strings; replies echo whatever was sent.
public enum RequestID: Sendable, Hashable, Codable {
    case string(String)
    case number(Int64)

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if let n = try? c.decode(Int64.self) {
            self = .number(n)
        } else {
            self = .string(try c.decode(String.self))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .string(let s): try c.encode(s)
        case .number(let n): try c.encode(n)
        }
    }
}

public enum Reply: Sendable, Hashable {
    case ok(id: RequestID, data: JSON)
    case failed(id: RequestID, error: String)

    public var id: RequestID {
        switch self {
        case .ok(let id, _), .failed(let id, _): id
        }
    }
}

/// Every draft, of sessions' boxes and of sessions not created yet, as they were at the host's count `revision`
/// (`DraftAnswer.revision`). Each change after it is a line of its own.
public struct DraftList: Decodable, Sendable, Hashable {
    public let drafts: [Draft]
    public let revision: UInt64
}

/// The session list: every session and the chats.
public struct SessionList: Decodable, Sendable, Hashable {
    public let sessions: [SessionEntry]
    /// Sessions under their Epic or parent Task, as the daemon groups them.
    public let groups: [SessionGroup]
    /// The chats: the app's first, then by name.
    public let chats: [ChatEntry]

    private enum Keys: String, CodingKey {
        case sessions, groups, chats
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        sessions = try c.decode([SessionEntry].self, forKey: .sessions)
        groups = try c.decodeIfPresent([SessionGroup].self, forKey: .groups) ?? []
        chats = try c.decodeIfPresent([ChatEntry].self, forKey: .chats) ?? []
    }
}

/// Sessions under their parent: an Epic with its own and its Tasks' sessions, or a parent Task with its own and its
/// subtasks'. A parent Task under an Epic is a group nested in the Epic's. The daemon decides membership; the list
/// draws each group as its parent's chat (or a header) with its children indented under it.
public struct SessionGroup: Decodable, Sendable, Hashable, Identifiable {
    public let parent: Parent
    /// The parent's chat, the group's head; nil when it has none yet.
    public let chat: ChatID?
    /// Unix milliseconds: its chat's creation, else its oldest session's. A top-level group's place in the list.
    public let createdAt: UInt64
    /// What it holds: its own and its children's sessions, and nested groups.
    public let children: [Child]

    public var id: String { parent.id }

    private enum CodingKeys: String, CodingKey {
        case parent, chat, children
        case createdAt = "created_at"
    }

    public init(parent: Parent, chat: ChatID?, createdAt: UInt64, children: [Child]) {
        self.parent = parent
        self.chat = chat
        self.createdAt = createdAt
        self.children = children
    }

    /// Every session key in the group, in order, nested groups' included.
    public var keys: [SessionKey] {
        children.flatMap { child -> [SessionKey] in
            switch child {
            case .session(let key): [key]
            case .group(let group): group.keys
            }
        }
    }

    /// The chat of the nearest group holding session `key`: a nested parent Task's before its Epic's. Nil when no group
    /// holding it has a chat.
    public func headChat(holding key: SessionKey) -> ChatID? {
        for child in children {
            switch child {
            case .session(let held) where held == key: return chat
            case .group(let nested):
                if nested.keys.contains(key) { return nested.headChat(holding: key) ?? chat }
            case .session: continue
            }
        }
        return nil
    }

    /// The chat of the nearest group around the one `chat` heads: a nested parent Task's Epic's. Nil when `chat` heads no
    /// group here, or no group around it has a chat.
    public func headChat(around chat: ChatID) -> ChatID? {
        for child in children {
            switch child {
            case .group(let nested) where nested.chat == chat: return self.chat
            case .group(let nested):
                if nested.chats.contains(chat) { return nested.headChat(around: chat) ?? self.chat }
            case .session: continue
            }
        }
        return nil
    }

    /// Every chat heading the group or a nested one.
    public var chats: [ChatID] {
        (chat.map { [$0] } ?? [])
            + children.flatMap { child -> [ChatID] in
                switch child {
                case .session: []
                case .group(let group): group.chats
                }
            }
    }

    public indirect enum Child: Decodable, Sendable, Hashable {
        case session(SessionKey)
        case group(SessionGroup)

        private enum Keys: String, CodingKey { case kind, session, group }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "session": self = .session(try c.decode(SessionKey.self, forKey: .session))
            case "group": self = .group(try c.decode(SessionGroup.self, forKey: .group))
            case let kind: throw UnknownVariant(kind: "group child", value: kind)
            }
        }
    }

    public struct Parent: Decodable, Sendable, Hashable {
        public let id: String
        public let reference: String?
        public let title: String
        public let kind: Kind

        public init(id: String, reference: String?, title: String, kind: Kind) {
            self.id = id
            self.reference = reference
            self.title = title
            self.kind = kind
        }
    }

    public enum Kind: String, Decodable, Sendable {
        case epic, task
    }
}

/// One line from the daemon on a `view` connection.
public enum Incoming: Sendable, Hashable {
    case reply(Reply)
    case sessions(SessionList)
    /// Every draft, after subscribing and when this connection fell behind.
    case drafts(DraftList)
    /// One draft changed.
    case draft(DraftAnswer)
    case daemon(DaemonState)
    /// A board or an item's page that's watched: all of it, or what changed.
    case work(WorkUpdate)
    case snapshot(Snapshot)
    case catchUp(CatchUp)
    case change(ChangeLine)
    case context(ContextLine)
    case notification(LocalNotification)
}

extension Incoming: Decodable {
    private enum Keys: String, CodingKey {
        case type, id, ok, data, error, sessions, state, notification, project, item
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "reply":
            let id = try c.decode(RequestID.self, forKey: .id)
            if try c.decode(Bool.self, forKey: .ok) {
                self = .reply(.ok(id: id, data: try c.decodeIfPresent(JSON.self, forKey: .data) ?? .null))
            } else {
                self = .reply(.failed(id: id, error: try c.decode(String.self, forKey: .error)))
            }
        case "sessions": self = .sessions(try SessionList(from: decoder))
        case "drafts": self = .drafts(try DraftList(from: decoder))
        case "draft":
            guard let change = try DraftAnswer(reply: try JSON(from: decoder)) else {
                throw UnknownVariant(kind: "draft line", value: "neither a draft nor gone")
            }
            self = .draft(change)
        case "daemon": self = .daemon(try c.decode(DaemonState.self, forKey: .state))
        case "board":
            self = .work(.board(try c.decode(ProjectID.self, forKey: .project), try WorkLine(all: decoder)))
        case "board_change":
            self = .work(.board(try c.decode(ProjectID.self, forKey: .project), try WorkLine(change: decoder)))
        case "item": self = .work(.page(try c.decode(WorkItemID.self, forKey: .item), try WorkLine(all: decoder)))
        case "item_change":
            self = .work(.page(try c.decode(WorkItemID.self, forKey: .item), try WorkLine(change: decoder)))
        case "snapshot": self = .snapshot(try Snapshot(from: decoder))
        case "catch_up": self = .catchUp(try CatchUp(from: decoder))
        case "change": self = .change(try ChangeLine(from: decoder))
        case "context": self = .context(try ContextLine(from: decoder))
        case "notification": self = .notification(try c.decode(LocalNotification.self, forKey: .notification))
        default: throw UnknownVariant(kind: "line", value: type)
        }
    }
}
