import PitonKit
import SwiftUI

/// A session not created yet: the session view with no conversation, and the prompt box at the bottom with its model and
/// thinking level, where it runs, and sandbox or host. Its text is a draft once there's any (listed in the sidebar,
/// shown on every device). Submitting saves it and creates the session from it; `created` gets where it went: the
/// session, or the parent's chat an Epic's or a parent Task's first prompt went to.
struct NewSessionView: View {
    @Environment(\.theme) private var theme
    let store: Store
    @State private var prompt: NewPrompt
    @State private var draft: PromptDraft
    @State private var images: DraftImages
    @State private var workers: [ProjectWorker] = []
    @State private var busy = false
    @Environment(ActionHandler.self) private var actions
    @State private var error: String?
    let created: (SessionScreen) -> Void
    /// The prompt was sent as it opened: its owner marks it sent, so it isn't sent again.
    let sent: () -> Void
    @Environment(\.typography) private var typography

    init(
        store: Store, prompt: NewPrompt, sent: @escaping () -> Void = {},
        created: @escaping (SessionScreen) -> Void
    ) {
        self.store = store
        self.created = created
        self.sent = sent
        // As the host has it now: who opens it may have read it a while ago.
        let prompt = prompt.current(in: store.drafts)
        let host = store.drafts.first { $0.key == prompt.id }
        _prompt = State(initialValue: prompt)
        let box = PromptDraft(
            store: store, target: prompt.session.target, key: prompt.id,
            existing: prompt.saved ? host?.text : nil)
        // A prompt opened from a tracker item starts with its text, not yet saved.
        if !prompt.saved, !prompt.text.isEmpty { box.edit(prompt.text) }
        _draft = State(initialValue: box)
        _images = State(initialValue: DraftImages(store: store, draft: box, attached: host?.images ?? []))
    }

    /// The prompt keeps its draft key so the sidebar's draft and this view stay one.
    private var project: DraftProject { prompt.session.project }

    var body: some View {
        // The layout a session keeps until it's live (`SessionStateView`): its project, checkout, and item centered with
        // what's happening under them, the box at the bottom. Submitting adds the progress under the header at once,
        // before the host answers, in the block `CreationProgress` shows next.
        VStack(alignment: .leading, spacing: 0) {
            VStack(spacing: theme.space.m) {
                SessionHeader(
                    project: store.projectName(project), checkout: checkoutLabel, runtime: prompt.session.runtime,
                    item: prompt.session.item
                )
                if busy {
                    Text(RunningStep.title.status)
                        .font(typography.content())
                        .foregroundStyle(theme.secondary)
                    PitonProgressBar(active: true).frame(maxWidth: 280)
                } else if let error {
                    Text(error)
                        .font(typography.content())
                        .foregroundStyle(theme.danger.fg)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .pitonCard(border: theme.danger.fg.opacity(0.6))
                        .frame(maxWidth: 520)
                }
            }
            .padding(theme.space.l)
            .inConversationColumn()
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(GridBackground())
        .safeAreaInset(edge: .bottom) {
            PromptBox(
                store: store, place: .target(listTarget), draft: draft, images: images,
                placeholder: "What should the agent do?",
                state: busy ? .disabled : .enabled,
                send: .first { text in Task { await submit(text) } }, settings: settings
            )
            .padding(.horizontal)
            .inConversationColumn()
            .padding(.vertical, theme.space.s)
        }
        .promptArea()
        .task {
            guard let project = store.project(project) else { return }
            workers = (try? await store.projectWorkers(project.id)) ?? []
        }
        // Sent as it opens (a tracker item's Start): the same submit the user would make, so a failure leaves the text
        // in the box with the error, to send again. Once only: `prompt` keeps its id across retargets.
        .task(id: prompt.id) {
            switch prompt.sending {
            case .now:
                sent()
                await submit(prompt.text)
            case .afterEditing:
                break
            }
        }
        // The host's copy of this prompt: submitted elsewhere, it's that session now; deleted or emptied elsewhere, the
        // box empties and keeps its project and choices.
        .onChange(of: hostState) { _, state in follow(state) }
        .onChange(of: draft.target) { _, target in
            guard case .newSession(let saved) = target else { return }
            prompt.session = saved
            images.target = target
        }
    }

    /// What the host has for this prompt's key.
    private enum HostState: Equatable {
        case draft(text: MessageText, images: [DraftImage], target: DraftTarget)
        /// Submitted (here or on another device): the session it created.
        case session(SessionKey)
        case none
    }

    private var hostState: HostState {
        if let saved = store.drafts.first(where: { $0.key == draft.key }) {
            return .draft(text: saved.text, images: saved.images, target: saved.target)
        }
        if let session = store.sessions.first(where: { $0.draft?.key == draft.key }) { return .session(session.key) }
        return .none
    }

    private func follow(_ state: HostState) {
        switch state {
        case .draft(let text, let saved, let target):
            draft.followTarget(target)
            draft.follow(text)
            images.follow(saved)
        case .session(let key): created(.session(key))
        case .none:
            draft.follow(nil)
            images.follow(nil)
        }
    }

    private var checkoutLabel: String { prompt.session.checkout.label }

    /// Where the model list comes from: the project and where it runs, whatever models and gates are chosen (they don't change
    /// the list, so it isn't fetched again for them).
    private var listTarget: DraftTarget {
        var session = prompt.session
        session.choice = .defaults
        session.gates = .defaults
        return session.target
    }

    private var settings: PromptSettings {
        PromptSettings(
            model: ModelSetting(
                source: .draft(listTarget), project: store.project(project)?.id, choice: prompt.session.choice,
                choose: { change(\.choice, to: $0.choice) }),
            place: SessionPlaceSetting(
                checkout: Binding(get: { prompt.session.checkout }, set: { change(\.checkout, to: $0) }),
                runtime: Binding(get: { prompt.session.runtime }, set: { change(\.runtime, to: $0) }),
                workers: workers.map(\.name)),
            gates: GatesSetting(gates: prompt.session.gates, change: { gates, _ in change(\.gates, to: gates) }))
    }

    private func change<Value>(_ part: WritableKeyPath<NewSession, Value>, to value: Value) {
        var session = prompt.session
        session[keyPath: part] = value
        apply(session)
    }

    private func apply(_ session: NewSession) {
        prompt.session = session
        let target = session.target
        // An image added from now on creates the draft for the new choices.
        images.target = target
        draft.retarget(target)
        Task {
            if case .refused(let refusal) = await draft.commitTarget() { error = refusal.message }
        }
    }

    /// Saves the text (so the draft exists), then creates the session from it. The box is disabled meanwhile; a failure
    /// enables it again with the text, and shows the error where the progress was.
    private func submit(_ text: MessageText) async {
        // The session is made from the host's draft at once: images still on their way wouldn't be in it.
        guard images.waiting.isEmpty else {
            error = "Images are still uploading: send once they're attached."
            return
        }
        busy = true
        defer { busy = false }
        error = nil
        draft.edit(text)
        // A draft with images exists on the host already; with only images, there's no text to save.
        // The session is made from the host's copy: only a save that reached it goes on.
        let expected = prompt.session.target
        switch await draft.commit() {
        case .saved:
            await create(expected)
        case .refused(let refusal):
            error = refusal.message
        case .lost:
            error = "The connection to Piton dropped: try again once it's back."
        case .pending:
            error = "Still saving: try again in a moment."
        }
    }

    /// The project's trust question, over everything; trusted (or declined), the session is created.
    private func ask(_ needed: TrustNeeded, expected: DraftTarget) {
        guard let workspace = store.project(project)?.path else {
            error = needed.refusal
            return
        }
        actions.dialog = .trust(needed) { decision in
            actions.dialog = nil
            guard let decision else { return }
            Task {
                busy = true
                defer { busy = false }
                do {
                    try await store.decideTrust(workspace: workspace, needed, decision)
                } catch {
                    self.error = String(describing: error)
                    return
                }
                await create(expected)
            }
        }
    }

    private func create(_ expected: DraftTarget) async {
        guard draft.target == expected else {
            error = "Session choices changed. Check them before sending again."
            return
        }
        do {
            switch try await store.createSession(draft: draft.key, expected: expected) {
            case .created(let entry): created(.session(entry.key))
            case .chat(let chat): created(.chat(chat))
            case .trustNeeded(let needed): ask(needed, expected: expected)
            }
        } catch {
            self.error = String(describing: error)
        }
    }
}
