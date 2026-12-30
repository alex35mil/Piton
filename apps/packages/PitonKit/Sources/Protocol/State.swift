import Foundation

// A session view's state: its queue, what the agent is doing, and the question the user is asked (`Questions.swift`).
// Mirrored from the daemon: see `Protocol.swift`.

/// The messages waiting for the agent: the daemon holds them until pi's boundaries, so each can be edited, removed, or
/// switched until it's delivered.
public struct Queue: Codable, Sendable, Hashable {
    public let messages: [QueuedMessage]

    public init(messages: [QueuedMessage] = []) {
        self.messages = messages
    }
}

/// The daemon's id for a queued message.
public typealias QueuedMessageID = UInt64

public struct QueuedMessage: Codable, Sendable, Hashable, Identifiable {
    public let id: QueuedMessageID
    /// How it's delivered: a steer at the next turn boundary, a follow-up when the run would stop.
    public let lane: Delivery
    public let text: String
    /// The references in `text`.
    public let references: [WrittenReference]
    public let images: [QueuedImage]
    public let state: QueuedState
    /// Whether Send Now applies (the core decides: the agent is idle, and it's waiting or kept after an abort).
    public let sendable: Bool
    /// The clients' ids of the sends it holds (`session.send`'s `message_id`), those the core saw land here: several
    /// once steers merged.
    public let messageIDs: [String]

    public init(
        id: QueuedMessageID, lane: Delivery, text: String, references: [WrittenReference] = [],
        images: [QueuedImage] = [], state: QueuedState,
        sendable: Bool = false, messageIDs: [String] = []
    ) {
        self.id = id
        self.lane = lane
        self.text = text
        self.references = references
        self.images = images
        self.state = state
        self.sendable = sendable
        self.messageIDs = messageIDs
    }

    enum CodingKeys: String, CodingKey {
        case id, lane, text, references, images, state, sendable
        case messageIDs = "message_ids"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(QueuedMessageID.self, forKey: .id)
        lane = try c.decode(Delivery.self, forKey: .lane)
        text = try c.decode(String.self, forKey: .text)
        references = try c.decodeIfPresent([WrittenReference].self, forKey: .references) ?? []
        images = try c.decode([QueuedImage].self, forKey: .images)
        state = try c.decode(QueuedState.self, forKey: .state)
        sendable = try c.decode(Bool.self, forKey: .sendable)
        // The daemon leaves it out when it knows none.
        messageIDs = try c.decodeIfPresent([String].self, forKey: .messageIDs) ?? []
    }

    /// Whether the user can change it: waiting or kept after an abort.
    public var changeable: Bool {
        switch state {
        case .waiting, .paused: true
        case .editing, .sending: false
        }
    }
}

/// An image of a queued message, fetched as a conversation's are (`session.image`).
public struct QueuedImage: Codable, Sendable, Hashable {
    public let image: ImageID
    public let mimeType: String

    enum CodingKeys: String, CodingKey {
        case image
        case mimeType = "mime_type"
    }
}

/// A change to a queued message.
public enum QueueChange: Sendable, Hashable {
    case remove(QueuedMessageID)
    /// Moves it to the other lane (steer or follow-up), at that lane's end.
    case switchLane(QueuedMessageID)
    /// Sends it now: first at the next boundary while the agent works, a run of its own when idle.
    case sendNow(QueuedMessageID)
    /// Opens it in the prompt box whose draft is `draft`: the box shows it, and gets back what it had when the edit ends.
    case edit(QueuedMessageID, draft: String)
    /// Leaves the edit: the message stays as it was.
    case cancelEdit(draft: String)
}

/// What a sent message became.
public enum SentMessage: Sendable, Equatable {
    /// pi has it (a prompt, a steer, or a follow-up the queue holds). `at` is the view's point whose state shows it
    /// (`ViewState.arriving`, or the item or queue entry tagged with its id); nil from a daemon that doesn't say.
    case delivered(at: ResumePoint?)
    /// The prompt box held a queued message: it was saved as edited, and the box gets back what it had (nil: empty).
    case edited(box: Draft?)
}

/// What a queue change did.
public enum QueueOutcome: Sendable, Equatable {
    case done
    /// The prompt box's draft now (the queued message, or what the box had before): nil when the box is empty.
    case box(Draft?)
    /// The daemon couldn't: the message was sent or removed, is with the agent, or is being edited.
    case refused(QueueRefusal, message: String)
}

/// Why the daemon refused a queue change.
public enum QueueRefusal: String, Sendable, Equatable {
    case alreadySent = "already_sent"
    case sending
    case beingEdited = "being_edited"
    case otherEditing = "other_editing"
    case notEditing = "not_editing"
    case agentWorking = "agent_working"
    /// A code this app doesn't know.
    case other
}

/// Where a queued message is.
public enum QueuedState: String, Codable, Sendable, Hashable {
    /// Waiting for its boundary.
    case waiting
    /// Kept after an abort until the user sends it.
    case paused
    /// Open in the prompt box.
    case editing
    /// Given to the agent: it's being delivered.
    case sending
}

public struct ViewState: Decodable, Sendable, Hashable {
    public let status: SessionStatus
    public let workspace: String
    public let runtime: SessionRuntime
    public let sessionID: String?
    public let sessionFile: String?
    public let sessionName: String?
    public let title: String?
    /// The model pi answers with, with the levels it supports; none before pi has one.
    public let model: ModelOption?
    public let thinkingLevel: ThinkingLevel?
    public let queue: Queue
    /// Other agents' messages and Piton's notices waiting for the agent, read-only: they go when it can take them.
    public let messages: [WaitingMessage]
    /// What the user is asked now: one question at a time.
    public let question: Question?
    /// The run pi is working on, from its start until it settles.
    public let run: ActiveRun?
    /// The compaction pi is running, from its start until it ends.
    public let compaction: ActiveCompaction?
    /// Messages this or another client sent that pi has or is preparing and the view doesn't show yet, by their
    /// `message_id`: a pending message waits while it's listed.
    public let arriving: [String]

    enum CodingKeys: String, CodingKey {
        case status, workspace, runtime, title, model, queue, messages, question, run, compaction, arriving
        case sessionID = "session_id"
        case sessionFile = "session_file"
        case sessionName = "session_name"
        case thinkingLevel = "thinking_level"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        status = try c.decode(SessionStatus.self, forKey: .status)
        workspace = try c.decode(String.self, forKey: .workspace)
        runtime = try c.decode(SessionRuntime.self, forKey: .runtime)
        sessionID = try c.decodeIfPresent(String.self, forKey: .sessionID)
        sessionFile = try c.decodeIfPresent(String.self, forKey: .sessionFile)
        sessionName = try c.decodeIfPresent(String.self, forKey: .sessionName)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        model = try c.decodeIfPresent(ModelOption.self, forKey: .model)
        thinkingLevel = try c.decodeIfPresent(ThinkingLevel.self, forKey: .thinkingLevel)
        queue = try c.decode(Queue.self, forKey: .queue)
        // The daemon leaves it out when nothing waits.
        messages = try c.decodeIfPresent([WaitingMessage].self, forKey: .messages) ?? []
        question = try c.decodeIfPresent(Question.self, forKey: .question)
        run = try c.decodeIfPresent(ActiveRun.self, forKey: .run)
        compaction = try c.decodeIfPresent(ActiveCompaction.self, forKey: .compaction)
        // The daemon leaves it out when nothing is on its way.
        arriving = try c.decodeIfPresent([String].self, forKey: .arriving) ?? []
    }
}

/// A message from another agent (or a notice about a child) waiting for the agent: the message as it shows once
/// delivered, and where it is.
public struct WaitingMessage: Codable, Sendable, Hashable, Identifiable {
    public let message: AgentMessage
    public let state: WaitingMessageState

    public var id: UInt64 { message.id }

    enum CodingKeys: String, CodingKey { case state }

    public init(message: AgentMessage, state: WaitingMessageState) {
        self.message = message
        self.state = state
    }

    /// The message's fields and `state`, side by side.
    public init(from decoder: Decoder) throws {
        message = try AgentMessage(from: decoder)
        state = try decoder.container(keyedBy: CodingKeys.self).decode(WaitingMessageState.self, forKey: .state)
    }

    public func encode(to encoder: Encoder) throws {
        try message.encode(to: encoder)
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(state, forKey: .state)
    }
}

/// Where a waiting message is.
public enum WaitingMessageState: String, Codable, Sendable, Hashable {
    /// Goes when the agent can take it.
    case waiting
    /// Two agents exchanged many messages with no word from the user: it goes once the user writes.
    case held
    /// Given to the agent: arriving.
    case sending
}

/// A run in progress: the verb the core picked for it ("Cooking spaghetti"), the same on every device, and what it's
/// doing now, when the core can tell.
public struct ActiveRun: Codable, Sendable, Hashable {
    public let verb: String
    public let doing: RunActivity?
}

/// What a run is doing now.
public enum RunActivity: Sendable, Hashable {
    case thinking
    case writing
    /// A tool call, by the tool's name.
    case tool(String)
    /// Nothing: its turn ended while a queued steer is edited, and it waits for the edit.
    case pausedForEdit
}

extension RunActivity: Codable {
    private enum CodingKeys: String, CodingKey {
        case type, name
    }

    private enum Kind: String, Codable {
        case thinking, writing, tool
        case pausedForEdit = "paused_for_edit"
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(Kind.self, forKey: .type) {
        case .thinking: self = .thinking
        case .writing: self = .writing
        case .tool: self = .tool(try container.decode(String.self, forKey: .name))
        case .pausedForEdit: self = .pausedForEdit
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .thinking: try container.encode(Kind.thinking, forKey: .type)
        case .writing: try container.encode(Kind.writing, forKey: .type)
        case .tool(let name):
            try container.encode(Kind.tool, forKey: .type)
            try container.encode(name, forKey: .name)
        case .pausedForEdit: try container.encode(Kind.pausedForEdit, forKey: .type)
        }
    }
}

/// A compaction in progress, and why pi started it.
public struct ActiveCompaction: Codable, Sendable, Hashable {
    public let reason: CompactionReason
}

/// Why pi compacts.
public enum CompactionReason: String, Codable, Sendable, Hashable {
    /// The user asked (`compact`).
    case manual
    /// The context passed pi's threshold.
    case threshold
    /// The model refused the context as too long.
    case overflow
}
