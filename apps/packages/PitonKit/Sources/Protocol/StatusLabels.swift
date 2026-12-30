/// The word each session status shows, as the daemon has it: Piton's, or the user's (`[sessions.status_labels]` in the
/// host file). A session's status is where its work stands when that shows, else what its agent is doing.
public struct StatusLabels: Codable, Sendable, Hashable {
    public let starting: String
    public let planning: String
    public let implementing: String
    public let blocked: String
    public let ready: String
    public let shipped: String
    public let canceled: String
    public let working: String
    public let idle: String
    public let needsInput: String
    public let stopping: String
    public let stopped: String

    enum CodingKeys: String, CodingKey {
        case starting, planning, implementing, blocked, ready, shipped, canceled, working, idle, stopping,
            stopped
        case needsInput = "needs_input"
    }

    /// Piton's own, until the daemon said.
    public static let builtIn = StatusLabels(
        starting: "Starting", planning: "Planning", implementing: "Implementing", blocked: "Blocked",
        ready: "Ready", shipped: "Shipped", canceled: "Canceled", working: "Working", idle: "Idle",
        needsInput: "Needs input",
        stopping: "Stopping", stopped: "Stopped")

    public func word(_ stage: WorkStage) -> String {
        switch stage {
        case .starting: starting
        case .planning: planning
        case .implementing: implementing
        case .blocked: blocked
        case .ready: ready
        case .shipped: shipped
        case .canceled: canceled
        }
    }

    public func word(_ status: SessionStatus) -> String {
        switch status {
        case .needsInput: needsInput
        case .working: working
        case .idle: idle
        case .stopping: stopping
        }
    }
}
