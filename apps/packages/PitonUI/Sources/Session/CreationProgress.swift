import PitonKit
import SwiftUI

/// What a session that isn't live shows where its conversation will be, centered: its project, checkout, and item
/// (`SessionHeader`) above a run's progress (the bar sweeping, and what the running step does), its failure (the error,
/// Discard or Cancel, and Retry for a resume, which has no prompt box), or a stopped session's Resume. A project that
/// needs the user's trust isn't an error: it says so, and the button that asks is Review.
struct CreationProgress: View {
    let store: Store
    let session: SessionEntry
    /// Retries a failed resume (a first run retries from its prompt box).
    let retry: () -> Void
    /// Runs one of its buttons' requests: the screen shows a failure.
    let request: (@escaping @MainActor () async throws -> Void) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: theme.space.m) {
            SessionHeader(
                project: session.project, checkout: session.checkout.label, runtime: session.runtime, item: session.item
            )
            switch session.state {
            case .creating(let run, let step):
                Text(status(run, step))
                    .font(theme.typography.content())
                    .foregroundStyle(theme.secondary)
                    .multilineTextAlignment(.center)
                PitonProgressBar(active: true)
                    .frame(maxWidth: 280)
            case .failed(let run, _, let error, let message):
                failure(run: run, error: error, message: message)
            case .stopped:
                Text("Stopped. Resuming starts the agent again on this conversation.")
                    .font(theme.typography.content())
                    .foregroundStyle(theme.secondary)
                    .multilineTextAlignment(.center)
                Button("Resume") { request { try await store.resume(session.key) } }
                    .buttonStyle(PitonButton(.filled))
            case .live:
                PitonProgressBar(active: true).frame(maxWidth: 280)
            }
        }
        .frame(maxWidth: 520)
        .padding(theme.space.l)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func status(_ run: SessionRun, _ step: RunningStep) -> String {
        switch run {
        case .first: step.status
        case .resume: "Resuming\u{2026}"
        }
    }

    @ViewBuilder private func failure(run: SessionRun, error: StepError, message: String) -> some View {
        let card = FailedRunCard(error, message: message)
        VStack(alignment: .leading, spacing: theme.space.s) {
            Text(card.text)
                .font(theme.typography.content())
                .foregroundStyle(card.textColor(theme))
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
            switch run {
            case .first:
                // The prompt is back in the box: sending it retries, answering the failure's question first.
                Text(hint(error))
                    .font(theme.typography.content(.footnote))
                    .foregroundStyle(theme.dim)
            case .resume:
                EmptyView()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .pitonCard(border: card.borderColor(theme).opacity(0.6))
        HStack(spacing: theme.space.s) {
            switch run {
            case .first:
                Button("Discard", role: .destructive) { request { try await store.discardSession(session.key) } }
                    .buttonStyle(PitonButton(.outline, role: .danger))
            case .resume:
                Button("Cancel") { request { try await store.discardSession(session.key) } }
                    .buttonStyle(PitonButton(.outline, role: .quiet))
                Button(card.retryTitle, action: retry)
                    .buttonStyle(PitonButton(.filled))
            }
        }
    }

    private func hint(_ error: StepError) -> String {
        switch error {
        case .worker(.some): "Send again to approve the new worker clone's protected files and retry."
        case .trustNeeded: "Send again to review it and start."
        case .title, .worker(nil), .launch, .prompt, .timedOut, .stopped, .interrupted, .fileInUse:
            "Send again to retry."
        }
    }
}

/// What a failed run's card says, and what its button does.
enum FailedRunCard: Equatable {
    /// The project needs the user's trust first: a question the button asks, not an error.
    case trustQuestion(project: String)
    /// Something went wrong, in the daemon's words.
    case error(String)

    init(_ error: StepError, message: String) {
        switch error {
        case .trustNeeded(let needed):
            // The daemon's message is for a terminal: it names the commands that answer.
            self = .trustQuestion(project: URL(fileURLWithPath: needed.source).lastPathComponent)
        case .title, .worker, .launch, .prompt, .timedOut, .stopped, .interrupted, .fileInUse:
            self = .error(message)
        }
    }

    var text: String {
        switch self {
        case .trustQuestion(let project):
            "\(project) needs your trust before this session can start. Review what it brings first."
        case .error(let message): message
        }
    }

    var retryTitle: String {
        switch self {
        case .trustQuestion: "Review"
        case .error: "Retry"
        }
    }

    func textColor(_ theme: Theme) -> Color {
        switch self {
        case .trustQuestion: theme.text
        case .error: theme.danger.fg
        }
    }

    func borderColor(_ theme: Theme) -> Color {
        switch self {
        case .trustQuestion: theme.accent.fg
        case .error: theme.danger.fg
        }
    }
}
