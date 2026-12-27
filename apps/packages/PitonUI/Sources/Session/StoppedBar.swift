import PitonKit
import SwiftUI

/// Why a conversation is only read: no agent runs it.
enum StoppedConversation: Hashable {
    /// The session is stopped: it resumes any time.
    case session
    /// Its worker was deleted.
    case archived
    /// A pi file no session has, of `project`; `resumable`: its checkout is still there.
    case file(String, project: String, resumable: Bool)
}

/// A conversation the session list doesn't have, opened from a search: what's read (`session` is the key the host reads
/// it by), and what its heading shows.
struct PastConversation: Hashable {
    let session: SessionKey
    let title: String
    /// Its project's source checkout; nil for the Assistant's.
    let project: String?
    let stopped: StoppedConversation
}

/// What's under a stopped conversation in the prompt box's place: that no agent runs it, and Resume, when it can. Reading
/// starts nothing.
struct StoppedBar: View {
    let store: Store
    let session: SessionKey
    let stopped: StoppedConversation
    @State private var resuming = false
    /// Why the last resume failed.
    @State private var failure: String?
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            HStack(spacing: theme.space.m) {
                Text(note)
                    .font(typography.content(.callout))
                    .foregroundStyle(theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let resume {
                    if resuming { PitonSpinner(.inline, tone: .accent, label: "Resuming") }
                    Button("Resume") { run(resume) }
                        .buttonStyle(PitonButton(.filled, size: .s))
                        .disabled(resuming)
                }
            }
            if let failure {
                PitonBanner(failure, role: .danger, style: .row)
            }
        }
        .padding(theme.space.m)
        .pitonShape(.l, fill: theme.raised, border: theme.hairline)
    }

    private var note: String {
        switch stopped {
        case .session: "Stopped. Resuming starts the agent again on this conversation."
        case .archived: "Its worker was deleted, so it can only be read."
        case .file(_, _, true): "No session has this conversation. Resuming makes it one."
        case .file(_, _, false): "No session has this conversation, and its worker was deleted, so it can only be read."
        }
    }

    private var resume: (@MainActor () async throws -> Void)? {
        switch stopped {
        case .session: { try await store.resume(session) }
        case .file(let file, let project, true):
            { actions.showResumed(try await store.resume(project: project, file: file), from: session) }
        case .archived, .file(_, _, false): nil
        }
    }

    private func run(_ resume: @escaping @MainActor () async throws -> Void) {
        resuming = true
        failure = nil
        Task {
            defer { resuming = false }
            do {
                try await resume()
            } catch {
                failure = String(describing: error)
            }
        }
    }
}
