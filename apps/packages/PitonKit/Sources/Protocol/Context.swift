import Foundation

// What a live session's widgets show, as the daemon sends it to the session's watchers (`context` lines).
// Mirrored from the daemon's `session/context.rs`: see `Protocol.swift`.

public struct ContextLine: Decodable, Sendable, Hashable {
    public let session: SessionKey
    public let context: SessionContext
}

/// What the user does to an MCP server (`session.mcp_server`), by the daemon's words.
public enum McpServerAction: String, Sendable, Hashable {
    case reconnect
    case signIn = "sign_in"
    /// For this session: no file changes.
    case turnOff = "turn_off"
    case turnOn = "turn_on"
}

/// What's around a live session. Each widget's part is nil when there's nothing to show: the widget is left out.
public struct SessionContext: Decodable, Sendable, Hashable {
    public let work: Work?
    public let diff: Diff?
    public let context: ContextUse?
    public let limits: LimitsUse?
    /// The session's project apps, oldest first.
    public let projectApps: [ProjectApp]
    public let environment: Environment
    /// Unix ms of the newest live read that confirmed the current item's state; nil while only tools reported it.
    public let checkedAt: UInt64?
    public let problems: [Problem]

    enum CodingKeys: String, CodingKey {
        case work, diff, context, limits, environment, problems
        case projectApps = "project_apps"
        case checkedAt = "checked_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        work = try c.decodeIfPresent(Work.self, forKey: .work)
        diff = try c.decodeIfPresent(Diff.self, forKey: .diff)
        context = try c.decodeIfPresent(ContextUse.self, forKey: .context)
        limits = try c.decodeIfPresent(LimitsUse.self, forKey: .limits)
        projectApps = try c.decodeIfPresent([ProjectApp].self, forKey: .projectApps) ?? []
        environment = try c.decode(Environment.self, forKey: .environment)
        checkedAt = try c.decodeIfPresent(UInt64.self, forKey: .checkedAt)
        problems = try c.decodeIfPresent([Problem].self, forKey: .problems) ?? []
    }

    /// What the session works on: its current item (the latest it took up) in full, its checkout's branch row, and the
    /// items and grouped pull requests it took up (`WorkHistory`).
    public struct Work: Decodable, Sendable, Hashable {
        public let current: CurrentItem?
        public let branch: BranchRow?
        public let history: WorkHistory?
    }

    /// The current item: its Status and stage, plan, inline PR, and a parent's children.
    public struct CurrentItem: Decodable, Sendable, Hashable {
        public let item: WorkItem
        /// The open work it waits for, while it's being planned or done.
        public let blockedBy: [LinkedWork]
        /// The open work that waits for it.
        public let blocks: [LinkedWork]
        public let plan: String?
        public let pullRequest: PullRequest?
        public let children: [WorkChild]

        enum CodingKeys: String, CodingKey {
            case item, blocks, plan, children
            case blockedBy = "blocked_by"
            case pullRequest = "pull_request"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            item = try c.decode(WorkItem.self, forKey: .item)
            blockedBy = try c.decodeIfPresent([LinkedWork].self, forKey: .blockedBy) ?? []
            blocks = try c.decodeIfPresent([LinkedWork].self, forKey: .blocks) ?? []
            plan = try c.decodeIfPresent(String.self, forKey: .plan)
            pullRequest = try c.decodeIfPresent(PullRequest.self, forKey: .pullRequest)
            children = try c.decodeIfPresent([WorkChild].self, forKey: .children) ?? []
        }
    }

    /// Work the widget names beside the session's own: it opens its session in Piton, or its page on the tracker.
    public struct LinkedWork: Decodable, Sendable, Hashable {
        /// Nil for a local Task and a Linear Project.
        public let reference: String?
        public let title: String
        public let url: String?
        /// The session on it, when there was one to open.
        public let session: SessionKey?
        /// Where it stands with no agent running; nil for open work that never started here.
        public let stage: WorkStage?
    }

    /// One of an Epic's or a parent Task's children, in plan order.
    public struct WorkChild: Decodable, Sendable, Hashable {
        public let work: LinkedWork
        public let progress: ChildProgress
        /// Its latest pull request.
        public let pullRequest: PullRequest?

        private enum Keys: String, CodingKey {
            case progress
            case pullRequest = "pull_request"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            work = try LinkedWork(from: decoder)
            progress = try c.decode(ChildProgress.self, forKey: .progress)
            pullRequest = try c.decodeIfPresent(PullRequest.self, forKey: .pullRequest)
        }
    }

    /// Where a child stands: the count leaves canceled ones out.
    public enum ChildProgress: String, Decodable, Sendable, Hashable {
        case open, done, canceled
    }

    /// The items the session took up, in order: the first is its main one, the last its current one. With how many
    /// items and pull requests that is, each counted once, for the collapsed row.
    public struct WorkHistory: Decodable, Sendable, Hashable {
        public let items: [HistoryItem]
        public let tasks: Int
        public let pullRequests: Int

        enum CodingKeys: String, CodingKey {
            case items, tasks
            case pullRequests = "pull_requests"
        }
    }

    public struct HistoryItem: Decodable, Sendable, Hashable {
        public let work: LinkedWork
        /// Its pull requests, in the order they were recorded.
        public let pullRequests: [PullRequest]
        public let state: HistoryState

        private enum Keys: String, CodingKey {
            case pullRequests = "pull_requests"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            work = try LinkedWork(from: decoder)
            pullRequests = try c.decodeIfPresent([PullRequest].self, forKey: .pullRequests) ?? []
            state = try HistoryState(from: decoder)
        }
    }

    /// What a History row shows besides its item.
    public enum HistoryState: Decodable, Sendable, Hashable {
        /// The session's current item, lit.
        case current
        case open
        /// Done or canceled, and when (Unix ms).
        case finished(changedAt: UInt64?)

        private enum Keys: String, CodingKey {
            case state
            case changedAt = "changed_at"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .state) {
            case "current": self = .current
            case "open": self = .open
            case "finished":
                self = .finished(changedAt: try c.decodeIfPresent(UInt64.self, forKey: .changedAt))
            case let state: throw UnknownVariant(kind: "history state", value: state)
            }
        }
    }

    public struct WorkItem: Decodable, Sendable, Hashable {
        public let reference: String?
        public let title: String
        public let url: String?
    }

    public struct PullRequest: Decodable, Sendable, Hashable, Identifiable {
        public let number: UInt64
        public let url: String
        public let state: PullState?
        public let checks: Checks?
        public var id: UInt64 { number }
    }

    public enum PullState: String, Decodable, Sendable {
        case open, draft, merged, closed
    }

    public enum Checks: String, Decodable, Sendable {
        case passing, failing, pending
    }

    /// The checkout's branch row: a working branch flowing into its target, or the base it's on.
    public enum BranchRow: Decodable, Sendable, Hashable {
        case working(name: String, target: String)
        case base(name: String)

        private enum Keys: String, CodingKey { case kind, name, target }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "working":
                self = .working(
                    name: try c.decode(String.self, forKey: .name), target: try c.decode(String.self, forKey: .target))
            case "base": self = .base(name: try c.decode(String.self, forKey: .name))
            case let kind: throw UnknownVariant(kind: "branch row", value: kind)
            }
        }
    }

    public struct Diff: Decodable, Sendable, Hashable {
        public let base: String
        public let added: UInt64
        public let removed: UInt64
        public let files: UInt64
        public let uncommitted: UInt64
        public let listed: [FileDiff]
        public let ahead: UInt64
        public let behind: UInt64
    }

    public struct FileDiff: Decodable, Sendable, Hashable, Identifiable {
        public let path: String
        public let added: UInt64
        public let removed: UInt64
        public var id: String { path }
    }

    public struct ContextUse: Decodable, Sendable, Hashable {
        /// Nil right after a compaction, until the next response.
        public let tokens: UInt64?
        public let window: UInt64
        public let percent: Double?
        public let totalTokens: UInt64
        public let cost: Double
        public let toolCalls: UInt64
        /// Where `percent` stands (the host's `[workspace.widgets.context.zones]`); nil with it.
        public let zone: Zone?

        enum CodingKeys: String, CodingKey {
            case tokens, window, percent, cost, zone
            case totalTokens = "total_tokens"
            case toolCalls = "tool_calls"
        }
    }

    /// Where a bar's value stands against the host's thresholds (the widgets' `zones`): the apps color it by this alone.
    public enum Zone: String, Decodable, Sendable, Hashable {
        case normal, warning, danger
    }

    public struct LimitsUse: Decodable, Sendable, Hashable {
        public let provider: String
        public let fiveHour: Window?
        public let weekly: Window?
        /// When the provider sent the report (Unix ms).
        public let at: UInt64
        public let fromSession: SessionKey
        /// The account's name, when the provider has more than one.
        public let scope: String?

        enum CodingKeys: String, CodingKey {
            case provider, weekly, at, scope
            case fiveHour = "five_hour"
            case fromSession = "from_session"
        }
    }

    /// A limits window as of the report, or reset since (its reset time passed).
    public enum Window: Decodable, Sendable, Hashable {
        /// Its use, and where it stands (the host's `[workspace.widgets.limits.zones]`).
        case used(percent: UInt32, resetsAt: UInt64?, zone: Zone)
        case reset(at: UInt64)

        private enum Keys: String, CodingKey {
            case state, used, at, zone
            case resetsAt = "resets_at"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .state) {
            case "used":
                self = .used(
                    percent: try c.decode(UInt32.self, forKey: .used),
                    resetsAt: try c.decodeIfPresent(UInt64.self, forKey: .resetsAt),
                    zone: try c.decode(Zone.self, forKey: .zone))
            case "reset": self = .reset(at: try c.decode(UInt64.self, forKey: .at))
            case let state: throw UnknownVariant(kind: "limits window", value: state)
            }
        }
    }

    public struct Environment: Decodable, Sendable, Hashable {
        public let runtime: RuntimeDetails
        public let clients: [ClientKind]
        public let fnox: Fnox
        /// The session's MCP servers, by name, as pi last reported them; none before the first report.
        public let mcp: [McpServer]
    }

    public struct McpServer: Decodable, Sendable, Hashable, Identifiable {
        public let name: String
        /// The `mcp.json` its entry came from, on the daemon's Mac; none for Piton's own server.
        public let file: String?
        public let state: McpServerState

        public var id: String { name }
    }

    public enum McpServerState: Decodable, Sendable, Hashable {
        case opening
        case connected(tools: Int)
        /// Counted as connected: pi reconnects it on the next call.
        case dropped
        /// Turned off for this session.
        case off
        /// `byProvider`: a pi provider's login, which the apps can't start; `details` says what does.
        case needsSignIn(details: String?, byProvider: Bool)
        /// `details`: why, and whether Piton keeps trying. `error`: pi's own text.
        case failed(details: String, error: String)

        private enum Keys: String, CodingKey {
            case kind, tools, details, error
            case byProvider = "by_provider"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "opening": self = .opening
            case "connected": self = .connected(tools: try c.decode(Int.self, forKey: .tools))
            case "dropped": self = .dropped
            case "off": self = .off
            case "needs_sign_in":
                self = .needsSignIn(
                    details: try c.decodeIfPresent(String.self, forKey: .details),
                    byProvider: try c.decode(Bool.self, forKey: .byProvider))
            case "failed":
                self = .failed(
                    details: try c.decode(String.self, forKey: .details),
                    error: try c.decode(String.self, forKey: .error))
            case let kind: throw UnknownVariant(kind: "MCP server state", value: kind)
            }
        }
    }

    public enum RuntimeDetails: Decodable, Sendable, Hashable {
        case host
        case sandbox(profile: String, presets: [String])

        private enum Keys: String, CodingKey { case kind, profile, presets }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "host": self = .host
            case "sandbox":
                self = .sandbox(
                    profile: try c.decode(String.self, forKey: .profile),
                    presets: try c.decodeIfPresent([String].self, forKey: .presets) ?? [])
            case let kind: throw UnknownVariant(kind: "context runtime", value: kind)
            }
        }
    }

    public enum ClientKind: Decodable, Sendable, Hashable {
        /// An app on its device, with the name its hello gave (the Mac app sends its computer name; an iPhone's is
        /// usually the generic "iPhone").
        case app(device: String, name: String?)
        case attached

        private enum Keys: String, CodingKey { case kind, device, name }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "app":
                self = .app(
                    device: try c.decode(String.self, forKey: .device),
                    name: try c.decodeIfPresent(String.self, forKey: .name))
            case "attached": self = .attached
            case let kind: throw UnknownVariant(kind: "client", value: kind)
            }
        }
    }

    public enum Fnox: Decodable, Sendable, Hashable {
        case off
        case on(secrets: [String])

        private enum Keys: String, CodingKey { case state, secrets }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .state) {
            case "off": self = .off
            case "on": self = .on(secrets: try c.decodeIfPresent([String].self, forKey: .secrets) ?? [])
            case let state: throw UnknownVariant(kind: "fnox", value: state)
            }
        }
    }

    public struct Problem: Decodable, Sendable, Hashable {
        /// `tracker` or `forge`.
        public let role: String
        public let during: During
        public let message: String

        /// What failed: reading it, or writing the work's Status to it.
        public enum During: String, Decodable, Sendable {
            case read, write
        }
    }
}
