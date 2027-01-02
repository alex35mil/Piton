import PitonKit
import SwiftUI

/// A session that's neither live nor stopped: its project, checkout, and state centered where the conversation will be (`CreationProgress`,
/// `SessionHeader` above its status), and a first run's prompt box at the bottom. While a first run's steps run, its prompt stays in
/// the box, disabled; when they fail, it's enabled again with the text, and sending it retries, answering the failure's
/// question (approving a new worker's protected files, trusting the project) in a dialog first. Once the session is live,
/// its conversation takes over (`ConversationView`), with the same box in the same place.
struct SessionStateView: View {
    @Environment(\.theme) private var theme
    let store: Store
    let session: SessionEntry
    /// A first run's prompt box: its draft and images, disabled while the steps run.
    @State private var box: (draft: PromptDraft, images: DraftImages)?
    /// Why this screen's last request failed (a retry, a model choice, a button's): cleared when the next one starts.
    @State private var failure: String?
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    init(store: Store, session: SessionEntry) {
        self.store = store
        self.session = session
        switch session.state {
        case .creating(.first, _), .failed(.first, _, _, _):
            let host = store.draft(of: session.key)
            let draft = PromptDraft(
                store: store, target: .session(session.key), key: host?.key ?? UUID().uuidString,
                existing: host?.text)
            let images = DraftImages(store: store, draft: draft, attached: host?.images ?? [])
            _box = State(initialValue: (draft, images))
        case .creating(.resume, _), .failed(.resume, _, _, _), .live, .stopped, .deleting, .deleteFailed, .clearFailed:
            _box = State(initialValue: nil)
        }
    }

    private var draft: PromptDraft? { box?.draft }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            CreationProgress(store: store, session: session, retry: retry, request: request)
            if let failure {
                Text(failure).font(typography.data(.caption)).foregroundStyle(theme.danger.fg).padding(.horizontal)
            }
        }
        // In the conversation column, where the conversation's items will be.
        .inConversationColumn()
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(GridBackground())
        .safeAreaInset(edge: .bottom) {
            VStack(spacing: theme.space.s) {
                FlagStrip(store: store, session: session.key)
                if let box {
                    PromptBox(
                        store: store, place: .session(session.key), draft: box.draft, images: box.images,
                        placeholder: "Prompt", state: promptState,
                        send: .first { _ in retry() }, settings: PromptSettings(model: models))
                }
            }
            .padding(.horizontal)
            .inConversationColumn()
            .padding(.vertical, box == nil && session.flag == nil ? 0 : theme.space.s)
        }
        .promptArea()
        // The host's draft, under whichever device's box made it: the box joins it (`PromptDraft.follow`).
        .onChange(of: store.draft(of: session.key).map { HostDraft(key: $0.key, text: $0.text) }) { _, host in
            draft?.follow(session: host)
        }
        .onChange(of: store.draft(of: session.key)?.images) { _, images in box?.images.follow(images) }
    }

    private var models: ModelSetting {
        ModelSetting(
            source: .firstRun(session.key, session.state), project: session.project?.id, choice: session.choice,
            chat: store.chat(running: session.key).map { chat in
                (.init(chat), { request { try await store.chooseChatModels(chat.chat, .default) } })
            }
        ) { pick in
            request { try await store.choose(session.key, pick.choice) }
        }
    }

    /// Disabled while the steps run; enabled once they failed, to edit and send again.
    private var promptState: PromptState {
        switch session.state {
        case .creating, .deleting, .deleteFailed, .clearFailed: .disabled
        case .failed, .live, .stopped: .enabled
        }
    }

    /// Runs one of this screen's requests; a failure shows under its progress until the next one starts.
    private func request(_ body: @escaping @MainActor () async throws -> Void) {
        failure = nil
        Task {
            do {
                try await body()
            } catch {
                failure = String(describing: error)
            }
        }
    }

    /// Retries the failed run: the box's text saved first, its question asked first when it has one.
    private func retry() {
        guard case .failed(_, _, let error, _) = session.state else { return }
        let key = session.key
        request { [draft] in
            if let draft { await draft.commit() }
            switch error {
            case .trustNeeded(let needed): askTrust(needed)
            case .worker(let files?): askApproval(files)
            case .title, .worker(nil), .launch, .prompt, .timedOut, .stopped, .interrupted, .fileInUse:
                try await store.retry(key)
            }
        }
    }

    private func askTrust(_ needed: TrustNeeded) {
        let key = session.key
        // Where it launches: a worker can have folders above it that its project doesn't.
        guard let workspace = session.workspace ?? session.project?.path else { return }
        actions.dialog = .trust(needed) { decision in
            actions.dialog = nil
            guard let decision else { return }
            request {
                do {
                    try await store.decideTrust(workspace: workspace, needed, decision)
                } catch {
                    // The session keeps the question it failed with: the retry asks about what's there now.
                    try? await store.retry(key)
                    throw error
                }
                try await store.retry(key)
            }
        }
    }

    /// A new worker's update changes protected files: approving them (that commit) retries.
    private func askApproval(_ files: ProtectedFilesUpdate) {
        let key = session.key
        let question = ProtectedFilesQuestion(files: files) { approved in
            actions.dialog = nil
            guard approved else { return }
            request { try await store.retry(key, approve: files.target) }
        }
        actions.dialog = ModalDialog(question) { actions.dialog = nil }
    }
}

/// Asks to approve the protected files a new worker's update writes, which the sandbox can't: approving retries with
/// them. `answer` gets whether they're approved.
struct ProtectedFilesQuestion: View {
    let files: ProtectedFilesUpdate
    let answer: (Bool) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        PitonDialog(
            title: "Approve the protected files?",
            message: "Retrying writes these protected files in the new worker clone, which the sandbox can't write.",
            actions: [DialogAction(title: "Approve and Retry", primary: true) { answer(true) }],
            content: list
        ) { answer(false) }
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            ForEach(files.files, id: \.self) { file in
                Text(file).font(theme.typography.data(.caption)).foregroundStyle(theme.text)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The project a session (or a new one) is in, its checkout, the item it's for (`#472`), and "host" when it runs
/// outside the sandbox, on one line, centered: what a session screen shows above its status before its conversation (the
/// window's title has the item's title). Sandbox, the default, isn't named.
struct SessionHeader: View {
    /// Its name; nil for the Assistant's session, which is in none.
    let project: String?
    let checkout: String
    let runtime: SessionRuntime
    let item: SessionItem?
    @Environment(\.theme) private var theme

    var body: some View {
        SectionLabel(parts.joined(separator: " \u{00b7} "), color: theme.secondary)
            .truncationMode(.middle)
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
    }

    private var parts: [String] {
        var parts = [project, checkout].compactMap { $0 }
        if let reference = item?.reference { parts.append(reference) }
        switch runtime {
        case .host: parts.append("host")
        case .sandbox: break
        }
        return parts
    }
}
