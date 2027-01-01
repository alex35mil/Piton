import Foundation

// The session list's wire types: sessions, drafts, checkouts, and a session's state and steps.
// Mirrored from the daemon: see `Protocol.swift`.

public enum SessionRuntime: String, Codable, Sendable {
    case sandbox
    case host
}

/// Which workflow gates wait for the user in a session or a chat (`true` waits, `false` goes on without asking):
/// chosen by whoever starts it, changed only by the user. See "Gates" in docs/design.md.
public struct Gates: Codable, Sendable, Hashable {
    /// A Task's plan approval. An issue carrying the plan gate label waits whatever this says.
    public var plan: Bool
    /// Submitting: commit, push, and the pull request.
    public var submit: Bool
    /// Shipping: the merge, Done, and cleanup.
    public var ship: Bool

    public init(plan: Bool, submit: Bool, ship: Bool) {
        self.plan = plan
        self.submit = submit
        self.ship = ship
    }

    /// Today's behavior: a plan waits only for its label; submitting and shipping wait.
    public static let defaults = Gates(plan: false, submit: true, ship: true)

    /// One gate, by name.
    public enum Gate: String, CaseIterable, Sendable, Hashable {
        case plan, submit, ship
    }

    /// Whether `gate` waits for the user.
    public subscript(gate: Gate) -> Bool {
        get {
            switch gate {
            case .plan: plan
            case .submit: submit
            case .ship: ship
            }
        }
        set {
            switch gate {
            case .plan: plan = newValue
            case .submit: submit = newValue
            case .ship: ship = newValue
            }
        }
    }

    var json: JSON {
        .object(["plan": .bool(plan), "submit": .bool(submit), "ship": .bool(ship)])
    }
}

public enum SessionStatus: String, Codable, Sendable {
    case idle
    case working
    case needsInput = "needs_input"
    case stopping
}

/// Where a session's work stands, as the daemon shows it: ready once its result is reviewed and reported and the agent
/// stopped. See "Stage" in docs/design.md.
public enum WorkStage: String, Codable, Sendable, Hashable {
    /// A new session for a tracker item, until its workflow starts.
    case starting
    case planning
    case implementing
    /// Planned or half done, its agent stopped, and other work has to finish first.
    case blocked
    case ready
    /// Merged, or a parent completed.
    case shipped
    /// Given up.
    case canceled
}

/// What a session is to the user, decided by the daemon from its checkout: a session (in a worker, for work), a thread
/// (at the project's source: a focused project chat, for discussion), or a chat's own. See "Threads" in docs/design.md.
public enum SessionKind: String, Decodable, Sendable, Hashable {
    case session
    case thread
    case chat
}

/// One entry of the session list: a Piton session in any state but archived. See "Sessions" in docs/design.md.
public struct SessionEntry: Decodable, Sendable, Hashable, Identifiable {
    /// Piton's session key: the session's identity from its draft on, kept across restarts.
    public let key: SessionKey
    public let kind: SessionKind
    /// Its project; nil for the Assistant's.
    public let project: ProjectRef?
    public let checkout: Checkout
    /// The folder pi runs in; nil until a new worker is created.
    public let workspace: String?
    public let runtime: SessionRuntime
    public let title: String?
    /// The tracker item the session was created for.
    public let item: SessionItem?
    public let state: SessionState
    /// Where its work stands; nil for a session on no workflow entity, a thread, a chat's but an Epic's or a parent Task's,
    /// and finished work while the agent runs.
    public let stage: WorkStage?
    /// Its prompt box's draft: a live session's composer, or a failed first run's kept prompt.
    public internal(set) var draft: SessionDraft?
    /// The model and thinking level a first run launches with, until it launched; a live session's are its view's.
    public let choice: ModelChoice
    /// Which workflow gates wait for the user. A chat's session follows its chat's (`ChatEntry.gates`).
    public let gates: Gates
    /// Unix milliseconds of its creation: the list's order.
    public let createdAt: UInt64
    /// Unix milliseconds of its last change.
    public let updatedAt: UInt64
    /// Unix milliseconds of its conversation's newest message: when it last moved. Nil until it has one.
    public let messageAt: UInt64?
    /// Messages from other agents (and Piton's notices) its pi doesn't have yet. The daemon shows a live session with
    /// some as working, not idle, until they're delivered.
    public let messagesWaiting: Int
    /// Something happened here the user hasn't seen: it finished, asks something, or failed. Opening it on any device, or
    /// answering it, reads it.
    public let unread: Bool
    /// The user's flag, until they clear it.
    public let flag: SessionFlag?
    /// What its agent showed the user; nil without any.
    public let previews: PreviewsMark?

    public var id: SessionKey { key }

    /// The live pi's state, while it runs.
    public var live: LiveSession? {
        switch state {
        case .live(let live): live
        case .creating, .failed, .stopped, .deleting, .deleteFailed, .clearFailed: nil
        }
    }

    private enum Keys: String, CodingKey {
        case key, kind, project, checkout, workspace, runtime, title, item, stage, draft, choice, reviewers, gates,
            unread,
            flag,
            previews
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case messageAt = "message_at"
        case messagesWaiting = "messages_waiting"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        var launch = try c.decodeIfPresent(ModelChoice.self, forKey: .choice) ?? .defaults
        launch.reviewer = try c.decode(Reviewers.self, forKey: .reviewers).one
        choice = launch
        key = try c.decode(SessionKey.self, forKey: .key)
        kind = try c.decode(SessionKind.self, forKey: .kind)
        project = try c.decodeIfPresent(ProjectRef.self, forKey: .project)
        checkout = try c.decode(Checkout.self, forKey: .checkout)
        workspace = try c.decodeIfPresent(String.self, forKey: .workspace)
        runtime = try c.decode(SessionRuntime.self, forKey: .runtime)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        item = try c.decodeIfPresent(SessionItem.self, forKey: .item)
        stage = try c.decodeIfPresent(WorkStage.self, forKey: .stage)
        draft = try c.decodeIfPresent(SessionDraft.self, forKey: .draft)
        gates = try c.decode(Gates.self, forKey: .gates)
        createdAt = try c.decode(UInt64.self, forKey: .createdAt)
        updatedAt = try c.decode(UInt64.self, forKey: .updatedAt)
        messageAt = try c.decodeIfPresent(UInt64.self, forKey: .messageAt)
        messagesWaiting = try c.decodeIfPresent(Int.self, forKey: .messagesWaiting) ?? 0
        unread = try c.decodeIfPresent(Bool.self, forKey: .unread) ?? false
        flag = try c.decodeIfPresent(SessionFlag.self, forKey: .flag)
        previews = try c.decodeIfPresent(PreviewsMark.self, forKey: .previews)
        state = try SessionState(from: decoder)
    }
}

/// A session's prompt box text, as the list carries it: its key (saves go under it), its text, and when it was typed.
public struct SessionDraft: Decodable, Sendable, Hashable {
    public let key: String
    public let text: MessageText
    public let images: [DraftImage]
    public let updatedAt: UInt64

    /// A session's `draft`, as the list would carry it.
    init(_ draft: Draft) {
        key = draft.key
        text = draft.text
        images = draft.images
        updatedAt = draft.updatedAt
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        key = try c.decode(String.self, forKey: .key)
        text = try c.decode(MessageText.self, forKey: .text)
        images = try c.decodeIfPresent([DraftImage].self, forKey: .images) ?? []
        updatedAt = try c.decode(UInt64.self, forKey: .updatedAt)
    }

    enum CodingKeys: String, CodingKey {
        case key, text, images
        case updatedAt = "updated_at"
    }
}

/// The unsent text and images of a prompt box, kept by the daemon so every client shows them. One model for every
/// prompt box: a session not created yet, a live session's, a failed first run's kept prompt. It exists only while it
/// has text or images. See "Drafts" in docs/design.md.
public struct Draft: Decodable, Sendable, Hashable, Identifiable {
    /// The client's id for it (a UUID made when its prompt box opened).
    public let key: String
    public let text: MessageText
    /// The images attached, in order: their data comes by id (`draft.image`).
    public let images: [DraftImage]
    public let target: DraftTarget
    /// A new session's project, in the session list.
    public let project: ProjectRef?
    /// Unix milliseconds of when its text was typed: the newer save wins.
    public let updatedAt: UInt64

    public var id: String { key }

    enum CodingKeys: String, CodingKey {
        case key, text, target, images, project
        case updatedAt = "updated_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        key = try c.decode(String.self, forKey: .key)
        text = try c.decode(MessageText.self, forKey: .text)
        images = try c.decodeIfPresent([DraftImage].self, forKey: .images) ?? []
        target = try c.decode(DraftTarget.self, forKey: .target)
        project = try c.decodeIfPresent(ProjectRef.self, forKey: .project)
        updatedAt = try c.decode(UInt64.self, forKey: .updatedAt)
    }
}

/// One image of a draft, as the host lists it: its id (its data comes by id), type, and size in bytes.
public struct DraftImage: Codable, Sendable, Hashable, Identifiable {
    public let id: String
    public let mimeType: String
    public let size: Int

    public init(id: String, mimeType: String, size: Int) {
        self.id = id
        self.mimeType = mimeType
        self.size = size
    }

    enum CodingKeys: String, CodingKey {
        case id, size
        case mimeType = "mime_type"
    }
}

/// The image types the agent takes. Anything else is converted to PNG before it's attached.
public enum AttachableImage {
    public static let types = ["image/png", "image/jpeg", "image/gif", "image/webp"]
    /// The host's limits: per image, and per draft.
    public static let maxBytes = 20 * 1024 * 1024
    public static let maxPerDraft = 10
}

/// How a new session's target names its project.
public enum DraftProject: Sendable, Hashable, Codable {
    /// By its number, on the host that counts it: another host's project can have the same one.
    case known(ProjectID, host: String)
    /// By its folder: how the app kept it before projects had numbers (`UnsentStorage`). The host finds the project.
    case path(String)

    private enum Keys: String, CodingKey { case id, host, path }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        if let path = try c.decodeIfPresent(String.self, forKey: .path) {
            self = .path(path)
        } else {
            self = .known(
                try c.decode(ProjectID.self, forKey: .id), host: try c.decode(String.self, forKey: .host))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .known(let id, let host):
            try c.encode(id, forKey: .id)
            try c.encode(host, forKey: .host)
        case .path(let path): try c.encode(path, forKey: .path)
        }
    }
}

/// What a draft is for.
public enum DraftTarget: Sendable, Hashable, Codable {
    /// A session that doesn't exist yet: its project and choices.
    case newSession(NewSession)
    /// An existing session's prompt box.
    case session(SessionKey)

    private enum Keys: String, CodingKey { case kind, project, checkout, runtime, item, choice, gates, session }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "new_session":
            self = .newSession(
                NewSession(
                    project: try c.decode(DraftProject.self, forKey: .project),
                    checkout: try c.decode(CheckoutChoice.self, forKey: .checkout),
                    runtime: try c.decode(SessionRuntime.self, forKey: .runtime),
                    item: try c.decodeIfPresent(SessionItem.self, forKey: .item),
                    choice: try c.decodeIfPresent(ModelChoice.self, forKey: .choice) ?? .defaults,
                    gates: try c.decode(Gates.self, forKey: .gates)))
        case "session": self = .session(try c.decode(SessionKey.self, forKey: .session))
        case let kind: throw UnknownVariant(kind: "draft target", value: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .newSession(let session):
            try c.encode("new_session", forKey: .kind)
            try c.encode(session.project, forKey: .project)
            try c.encode(session.checkout, forKey: .checkout)
            try c.encode(session.runtime, forKey: .runtime)
            try c.encodeIfPresent(session.item, forKey: .item)
            try c.encode(session.choice, forKey: .choice)
            try c.encode(session.gates, forKey: .gates)
        case .session(let key):
            try c.encode("session", forKey: .kind)
            try c.encode(key, forKey: .session)
        }
    }

    var json: JSON {
        // Encoding a plain value can't fail.
        (try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(self))) ?? .null
    }
}

/// Where in its project a session runs. The daemon decides it from the worker's git config and folder layout
/// (`<repo>.workers/<name>` next to `<repo>`), so clients never parse folder names.
public enum Checkout: Sendable, Hashable, Decodable {
    /// The project's source checkout.
    case source
    /// A new worker the session creates when it's submitted.
    case newWorker
    /// A worker of the project, `<repo>.workers/<name>`.
    case worker(name: String)

    private enum Keys: String, CodingKey { case kind, name }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "source": self = .source
        case "new_worker": self = .newWorker
        case "worker": self = .worker(name: try c.decode(String.self, forKey: .name))
        case let kind: throw UnknownVariant(kind: "checkout", value: kind)
        }
    }
}

/// The tracker item a session was created for.
public struct SessionItem: Codable, Sendable, Hashable {
    public let id: String
    /// `#12` or `ENG-12`; nil for a Linear Project.
    public let reference: String?
    public let title: String

    /// Keep a page supplied by the host when round-tripping a saved draft's target.
    public let url: String?

    public init(id: String, reference: String?, title: String, url: String? = nil) {
        self.url = url
        self.id = id
        self.reference = reference
        self.title = title
    }
}

/// A session's state, with what each state's view needs. A session exists from its submit on; until then its prompt is
/// a `Draft`.
public enum SessionState: Sendable, Hashable, Decodable {
    /// Running its steps.
    case creating(run: SessionRun, step: RunningStep)
    case live(LiveSession)
    /// A step failed or timed out. A first run's prompt is its `draft`, to edit before a retry.
    case failed(run: SessionRun, step: SessionStep, error: StepError, message: String)
    /// Its pi ended: it resumes (`session.resume`) any time.
    case stopped
    /// Its worker is being deleted, and it with it: until the worker's files are gone.
    case deleting
    /// Its worker's deletion failed: the worker is as it was, and the session stopped.
    case deleteFailed(message: String)
    /// Its worker was deleted, but some of its files couldn't be removed. It can't resume, and goes once they're gone.
    case clearFailed(message: String)

    private enum Keys: String, CodingKey { case state, run, step, error, message }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .state) {
        case "creating":
            self = .creating(run: try c.decode(SessionRun.self, forKey: .run), step: try RunningStep(from: decoder))
        case "live": self = .live(try LiveSession(from: decoder))
        case "failed":
            self = .failed(
                run: try c.decode(SessionRun.self, forKey: .run), step: try c.decode(SessionStep.self, forKey: .step),
                error: try c.decode(StepError.self, forKey: .error),
                message: try c.decode(String.self, forKey: .message))
        case "stopped": self = .stopped
        case "deleting": self = .deleting
        case "delete_failed": self = .deleteFailed(message: try c.decode(String.self, forKey: .message))
        case "clear_failed": self = .clearFailed(message: try c.decode(String.self, forKey: .message))
        case let state: throw UnknownVariant(kind: "session state", value: state)
        }
    }
}

/// A live session's pi.
public struct LiveSession: Decodable, Sendable, Hashable {
    public let status: SessionStatus
    /// Unix milliseconds of the status's last change, or the launch: its last activity.
    public let activeAt: UInt64
    public let clients: Int
    public let pid: UInt32?
    /// pi's current session id and file; they change on `switch_session` / `new_session`.
    public let piID: String?
    public let piFile: String?

    enum CodingKeys: String, CodingKey {
        case status, clients, pid
        case activeAt = "active_at"
        case piID = "pi_id"
        case piFile = "pi_file"
    }
}

/// What ending a session's pi now would lose.
public struct Unfinished: Decodable, Sendable, Hashable {
    /// The agent works, compacts, or has a message it's about to start on.
    public let working: Bool
    /// A question waits for the user.
    public let needsInput: Bool
    /// The queued messages: the queue goes with pi.
    public let queued: Int

    public init(working: Bool, needsInput: Bool, queued: Int) {
        self.working = working
        self.needsInput = needsInput
        self.queued = queued
    }

    enum CodingKeys: String, CodingKey {
        case working, queued
        case needsInput = "needs_input"
    }
}

/// `session.restart`.
public enum RestartReply: Sendable, Hashable {
    /// The session is live again, on its conversation.
    case restarted
    /// Nothing changed: a restart would lose this. Ask, then send with `interrupt`.
    case unfinished(Unfinished)
}

extension RestartReply: Decodable {
    private enum Keys: String, CodingKey { case state }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .state) {
        case "restarted": self = .restarted
        case "unfinished": self = .unfinished(try Unfinished(from: decoder))
        case let state:
            throw DecodingError.dataCorruptedError(forKey: .state, in: c, debugDescription: "unknown reply \(state)")
        }
    }
}

/// Which run of the steps: the first, which ends by sending the draft, or a resume.
public enum SessionRun: String, Decodable, Sendable {
    case first
    case resume
}

/// A creation step, in the order a first run takes them.
public enum SessionStep: String, Decodable, Sendable, CaseIterable {
    case title
    case worker
    case launch
    case prompt
}

/// The step a creating session runs, with what it says about itself.
public enum RunningStep: Sendable, Hashable, Decodable {
    case title
    /// `retrying`: the connection to the remote failed, and it's being tried again.
    case worker(retrying: RemoteRetry?)
    case launch
    case prompt

    private enum Keys: String, CodingKey { case step, retrying }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(SessionStep.self, forKey: .step) {
        case .title: self = .title
        case .worker: self = .worker(retrying: try c.decodeIfPresent(RemoteRetry.self, forKey: .retrying))
        case .launch: self = .launch
        case .prompt: self = .prompt
        }
    }

    /// What the step is doing, as the creation screen and the session list say it. Starting the agent and sending it
    /// the first prompt read as one.
    public var status: String {
        switch self {
        case .title: "Generating title\u{2026}"
        case .worker(nil): "Preparing the worker\u{2026}"
        case .worker(.some(let retry)):
            "\(retry.host) isn't responding, trying again (\(retry.attempt) of \(retry.attempts))\u{2026}"
        case .launch, .prompt: "Starting the agent\u{2026}"
        }
    }
}

/// A read of the project's remote being tried again after its connection failed.
public struct RemoteRetry: Decodable, Sendable, Hashable {
    /// The remote's host, as the daemon names it.
    public let host: String
    /// The attempt that runs, out of `attempts`.
    public let attempt: Int
    public let attempts: Int
}

/// Why a step failed, with what a retry needs to answer.
public enum StepError: Sendable, Hashable, Decodable {
    case title
    /// The new worker was refused; a protected-files refusal carries what the user approves before a retry.
    case worker(protectedFiles: ProtectedFilesUpdate?)
    /// The repository needs the user's trust first: decide, then retry.
    case trustNeeded(TrustNeeded)
    case launch
    case prompt
    case timedOut
    /// A client stopped the session before it was ready.
    case stopped
    case interrupted
    case fileInUse(session: SessionKey)

    private enum Keys: String, CodingKey { case kind, refusal, needed, session }
    private enum RefusalKeys: String, CodingKey { case kind }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "title": self = .title
        case "worker":
            let refusal = try c.nestedContainer(keyedBy: RefusalKeys.self, forKey: .refusal)
            switch try refusal.decode(String.self, forKey: .kind) {
            case "protected_files_update":
                self = .worker(protectedFiles: try c.decode(ProtectedFilesUpdate.self, forKey: .refusal))
            default: self = .worker(protectedFiles: nil)
            }
        case "trust_needed": self = .trustNeeded(try c.decode(TrustNeeded.self, forKey: .needed))
        case "launch": self = .launch
        case "prompt": self = .prompt
        case "timed_out": self = .timedOut
        case "stopped": self = .stopped
        case "interrupted": self = .interrupted
        case "file_in_use": self = .fileInUse(session: try c.decode(SessionKey.self, forKey: .session))
        case let kind: throw UnknownVariant(kind: "step error", value: kind)
        }
    }
}

/// A new worker's checkout would change protected files: the user approves `target`'s changes, then the session retries.
public struct ProtectedFilesUpdate: Decodable, Sendable, Hashable {
    public let upstream: String
    /// The commit the approval names.
    public let target: String
    /// The files it changes, relative to the worker.
    public let files: [String]
}
