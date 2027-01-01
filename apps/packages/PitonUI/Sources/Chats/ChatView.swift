import PitonKit
import SwiftUI

/// A chat in the detail column, under its heading: on the Mac the detail's top row, on the conversation column
/// (`SessionHeading`), on iOS the navigation bar, as a session's is (its title, its project as the subtitle, its menu);
/// both name a parent's chat's project (a project's and the app's name theirs already). Once it has a session, that session's screen in any state
/// (`SessionView` over its key, without the session's own heading): its conversation while live, its progress while
/// starting, Resume when stopped; its messages go through the chat (`chat.send`). Before its first message, the chat's
/// own screen (`ChatStart`).
struct ChatView: View {
    let store: Store
    let chat: ChatEntry

    var body: some View {
        #if os(macOS)
            ChatContent(store: store, chat: chat)
                .sessionHeading(.chat(chat.chat), project: SessionHeading.project(of: chat), title: chat.name)
        #else
            ChatContent(store: store, chat: chat)
                .barTitle(chat.name, phone: .inline)
                .navigationSubtitle(SessionHeading.project(of: chat) ?? "")
                .toolbar {
                    if let session = chat.session {
                        ToolbarItem(placement: .primaryAction) { PreviewsButton(session: session.key) }
                            .sharedBackgroundVisibility(.hidden)
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Menu {
                            SessionMenuItems(target: .chat(chat.chat))
                        } label: {
                            Label("Chat", systemImage: "ellipsis.circle")
                        }
                    }
                }
        #endif
    }
}

/// A chat's screen without the window's bar: its session's screen once it has one, else the chat's own. The window's
/// detail (`ChatView`) and the floating panel both show it.
struct ChatContent: View {
    let store: Store
    let chat: ChatEntry

    var body: some View {
        if let session = chat.session {
            SessionView(store: store, session: session.key, chrome: .none).id(session.key)
        } else {
            ChatStart(store: store, chat: chat).id(chat.chat)
        }
    }
}

/// A chat before its first message: its empty state and a prompt box whose message starts the chat's session.
private struct ChatStart: View {
    let store: Store
    let chat: ChatEntry
    @State private var draft: PromptDraft
    @State private var images: DraftImages
    /// The project's workflows, once known: Set up Piton shows when they aren't set up.
    @State private var workflows: WorkflowsState?
    @State private var sending = false
    @State private var error: String?
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    init(store: Store, chat: ChatEntry) {
        self.store = store
        self.chat = chat
        // The box's text stays on this device until it's sent (`Store.chatDrafts`): a chat has no session to keep a draft
        // under yet.
        let draft = PromptDraft(
            target: .session(chat.session?.key ?? 0), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
        if let kept = store.chatDrafts[chat.chat] { draft.edit(kept) }
        _draft = State(initialValue: draft)
        _images = State(initialValue: DraftImages(store: store, draft: draft))
    }

    var body: some View {
        VStack(spacing: theme.space.m) {
            PitonEmptyState(title, symbol: .system(ChatSymbol.name(chat.subject) ?? "bubble.left"), hint: hint)
            if workflows == .notSetUp {
                Button("Set Up Piton") { send("/project-setup") }
                    .buttonStyle(PitonButton(.filled))
                    .disabled(sending)
            }
            if sending { PitonSpinner(.standalone, tone: .accent, label: "Starting") }
            if let error {
                Text(error)
                    .font(typography.data(.caption))
                    .foregroundStyle(theme.danger.fg)
                    .textSelection(.enabled)
            }
        }
        .padding(theme.space.l)
        .inConversationColumn()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(GridBackground())
        .safeAreaInset(edge: .bottom) {
            PromptBox(
                store: store, place: .chat(chat.chat), draft: draft, images: images,
                placeholder: "Message \(chat.name)\u{2026}",
                state: sending ? .disabled : .enabled, send: .first { text in send(text) },
                settings: PromptSettings(model: models, gates: gates)
            )
            .padding(.horizontal)
            .inConversationColumn()
            .padding(.vertical, theme.space.s)
        }
        .promptArea()
        .onChange(of: draft.text) { _, text in store.chatDrafts[chat.chat] = text.isEmpty ? nil : text }
        .task(id: chat.chat) { await readWorkflows() }
    }

    /// The chat's models, its own or the followed default: every session it starts runs with them.
    private var models: ModelSetting {
        ModelSetting(
            source: .chat(chat.chat), project: chat.subject.project?.id, choice: chat.models.choice,
            chat: (.init(chat), { request { try await store.chooseChatModels(chat.chat, .default) } })
        ) { pick in
            request { try await store.chooseChatModels(chat.chat, .own(pick.choice), over: pick.over) }
        }
    }

    /// A parent's chat's gates: what its own work waits for ("drive this Epic unattended"), kept until changed. The
    /// Assistant's and a project's chat have none.
    private var gates: GatesSetting? {
        chat.gates.map { chatGates in
            GatesSetting(gates: chatGates) { gates, flipped in
                request { try await store.setChatGate(chat.chat, flipped, asks: gates[flipped]) }
            }
        }
    }

    private var title: String { chat.name }

    /// What the chat is for, and that nothing runs until the first message.
    private var hint: String {
        let starts = "The agent starts with your first message."
        switch chat.subject {
        case .app: return "Ask about Piton: how it works, and changing its settings. \(starts)"
        case .project:
            return "Talk about the project: what to build next, whether an idea is worth it, filing issues. \(starts)"
        case .parent:
            let kind = chat.parentKind?.label ?? "parent"
            return "Plan and drive this \(kind.lowercased()), and talk about its Tasks. \(starts)"
        }
    }

    /// A project's workflows, for Set up Piton: the daemon decides them when the project opens (asking its trust
    /// question first, which the first message would ask anyway).
    private func readWorkflows() async {
        guard case .project(let project) = chat.subject else { return }
        switch try? await store.openProject(project.path) {
        case .ready(let project)?: workflows = project.workflows
        case .trustNeeded?, nil: workflows = nil
        }
    }

    /// Sends the box's text (or Set up Piton's prompt) through the chat. A trust question comes first when the project
    /// needs one; once answered, the message goes again.
    private func send(_ text: MessageText) {
        guard !text.isBlank else { return }
        sending = true
        error = nil
        Task {
            defer { sending = false }
            do {
                switch try await store.startChat(chat.chat, text: text) {
                case .session: draft.edit("")
                case .trustNeeded(let needed): askTrust(needed, then: text)
                }
            } catch {
                self.error = String(describing: error)
            }
        }
    }

    /// Runs one of this screen's requests; a failure shows under the empty state until the next one starts.
    private func request(_ body: @escaping @MainActor () async throws -> Void) {
        error = nil
        Task {
            do {
                try await body()
            } catch {
                self.error = String(describing: error)
            }
        }
    }

    private func askTrust(_ needed: TrustNeeded, then text: MessageText) {
        // The Assistant has no project to answer for.
        guard let project = chat.subject.project?.path else {
            error = needed.refusal
            return
        }
        actions.dialog = .trust(needed) { decision in
            actions.dialog = nil
            guard let decision else { return }
            request {
                try await store.decideTrust(workspace: project, needed, decision)
                send(text)
            }
        }
    }
}
