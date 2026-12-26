import Foundation
import PitonKit

/// Where a worker's deletion is between the user asking for it and the host accepting it: what its dialog shows
/// (`Step`), and what moves it on. Once accepted, the deletion goes on at the host and shows in the session list. The
/// dialog can be hidden while the request is on its way: what came of it is then reported in a dialog of its own.
@MainActor @Observable
final class DeleteWorkerFlow {
    enum Step: Equatable {
        /// The host looks at what deleting it does.
        case checking(CheckCause)
        /// `changed`: the worker isn't as the user last saw it, so its deletion was refused.
        case confirm(WorkerDeleteCheck, changed: Bool)
        case sending(WorkerDeleteCheck)
        /// The host couldn't tell what deleting it does.
        case uncheckable(String)
        case refused(String)
        /// The connection dropped after the deletion went out: the host may have started it.
        case unanswered
    }

    /// Why the worker is checked, which decides what a check that fails says.
    enum CheckCause: Equatable {
        case asked, changed, unanswered
    }

    private(set) var step: Step
    /// The worker as the last check named it.
    private(set) var worker: WorkerDeleteCheck.Worker?
    var deleteSessions = false
    @ObservationIgnored private var hidden = false
    @ObservationIgnored private let fetch: () async throws -> WorkerDeleteReply
    @ObservationIgnored private let send: (WorkerDeleteCheck, _ sessions: Bool) async throws -> WorkerDeleteOutcome
    /// Closes the dialog.
    @ObservationIgnored private let close: () -> Void
    /// Says, once the dialog is hidden, why the worker wasn't deleted: a title and a message.
    @ObservationIgnored private let report: (String, String) -> Void

    init(
        step: Step = .checking(.asked), fetch: @escaping () async throws -> WorkerDeleteReply,
        send: @escaping (WorkerDeleteCheck, _ sessions: Bool) async throws -> WorkerDeleteOutcome,
        close: @escaping () -> Void, report: @escaping (String, String) -> Void
    ) {
        self.step = step
        self.fetch = fetch
        self.send = send
        self.close = close
        self.report = report
        switch step {
        case .confirm(let check, _), .sending(let check): worker = check.worker
        case .checking, .uncheckable, .refused, .unanswered: break
        }
    }

    /// The dialog appeared.
    func start() async {
        switch step {
        case .checking(let cause): await check(cause)
        case .confirm, .sending, .uncheckable, .refused, .unanswered: break
        }
    }

    /// Asks the host again after a step that ended without a deletion.
    func again() async {
        switch step {
        case .uncheckable, .refused: await check(.asked)
        case .unanswered: await check(.unanswered)
        case .checking, .confirm, .sending: break
        }
    }

    /// The user confirmed what's shown.
    func delete() async {
        guard case .confirm(let check, _) = step else { return }
        step = .sending(check)
        do {
            switch try await send(check, deleteSessions) {
            case .accepted: finish()
            case .changed:
                if hidden {
                    report(Self.notDeleted, "It changed after you confirmed. Delete it again to see what's in it now.")
                } else {
                    await self.check(.changed)
                }
            case .refused(let message): refuse(message)
            }
        } catch Connection.RequestError.unconfirmed {
            step = .unanswered
            if hidden { report(Self.maybeDeleted, Self.unansweredMessage) }
        } catch {
            refuse(Self.reason(error))
        }
    }

    /// The dialog went away, whoever closed it. A request on its way goes on.
    func hide() { hidden = true }

    private func check(_ cause: CheckCause) async {
        step = .checking(cause)
        do {
            switch try await fetch() {
            case .ready(let check):
                worker = check.worker
                step = .confirm(check, changed: cause == .changed)
            // What was asked for is happening, or has.
            case .deleting, .gone: finish()
            }
        } catch {
            switch cause {
            case .asked, .changed: step = .uncheckable(Self.reason(error))
            // Still not known: it may have been deleted.
            case .unanswered: step = .unanswered
            }
        }
    }

    private func refuse(_ message: String) {
        step = .refused(message)
        if hidden { report(Self.notDeleted, message) }
    }

    /// Closes the dialog while it's this one that's open.
    private func finish() {
        if !hidden { close() }
    }

    private static func reason(_ error: any Error) -> String {
        if let error = error as? Connection.RequestError, error.isLost { return "The connection to Piton dropped." }
        return String(describing: error)
    }

    static let notDeleted = "Worker wasn't deleted"
    static let maybeDeleted = "Was the worker deleted?"
    static let unansweredMessage =
        "The connection dropped before Piton answered. If the deletion started, the worker shows as Deleting in the "
        + "session list, or is gone."
}
