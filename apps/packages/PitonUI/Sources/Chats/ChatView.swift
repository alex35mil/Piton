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
                .sessionHeading(id: "chat:\(chat.chat)", project: project, title: chat.name) {
                    HeadingMenu { ChatMenuItems(store: store, chat: chat) }
                }
        #else
            ChatContent(store: store, chat: chat)
                .barTitle(chat.name, phone: .inline)
                .navigationSubtitle(project ?? "")
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        Menu {
                            ChatMenuItems(store: store, chat: chat)
                        } label: {
                            Label("Chat", systemImage: "ellipsis.circle")
                        }
                    }
                }
        #endif
    }

    /// The project line: a parent's chat's project; none for a project's (its name is the project's) or the app's.
    private var project: String? {
        switch chat.scope {
        case .parent(let source, _): SessionHeading.projectName(source)
        case .app, .project: nil
        }
    }
}

/// A chat's screen without the window's bar: its session's screen once it has one, else the chat's own. The window's
/// detail (`ChatView`) and the floating chat both show it.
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

/// What can be done to a chat: its memory, the floating chat on it, Mark as Unread, Clear Context (the Assistant's or a project's that ran), Compact
/// Context while it's idle, Restart and Stop while it runs, and for a parent's chat whose session runs in a worker, Delete Worker (the chat moves to History with
/// it), or Keep Worker after a deletion that failed; while the worker is being deleted, only its memory and the floating chat. A chat is always there: no rename, discard, or delete; its session resumes with its next message. The chat's
/// heading menu and a sidebar row's context menu show them (`ChatMenuItems`).
enum ChatMenu {
    @MainActor static func entries(store: Store, chat: ChatEntry, actions: ActionHandler) -> [MenuEntry] {
        var entries = [
            MenuEntry(id: "memory", title: "Edit Memory…", systemImage: "books.vertical") {
                actions.editingMemory = chat
            }
        ]
        // Not over itself: the chat on screen is already shown.
        if actions.selectedChat?.chat != chat.chat {
            entries.append(
                MenuEntry(id: "floating", title: "Open Floating", systemImage: "rectangle.stack") {
                    actions.floating = chat.chat
                })
        }
        let session: SessionEntry? =
            switch chat.session?.state {
            case .deleting?: nil
            case .creating?, .live?, .failed?, .stopped?, .deleteFailed?, nil: chat.session
            }
        if let session, !session.unread {
            entries.append(
                MenuEntry(id: "unread", title: "Mark as Unread", systemImage: "bell.badge") {
                    actions.markUnread(session.key)
                })
        }
        if chat.scope.rotates, session != nil {
            entries.append(
                MenuEntry(id: "clear", title: "Clear Context…", systemImage: "eraser") { actions.confirmClear(chat) })
        }
        if let session, let live = session.live {
            if live.status == .idle {
                entries.append(
                    MenuEntry(
                        id: "compact", title: "Compact Context", systemImage: "arrow.down.right.and.arrow.up.left"
                    ) { actions.compact(session.key) })
            }
            entries.append(
                MenuEntry(id: "restart", title: "Restart", systemImage: "arrow.clockwise") { actions.restart(session) })
        }
        if chat.live != nil {
            entries.append(
                MenuEntry(id: "stop", title: "Stop", systemImage: "stop.fill", role: .danger) {
                    actions.run("Chat didn't stop") { try await store.stopChat(chat.chat) }
                })
        }
        if let session, case .deleteFailed = session.state {
            entries.append(
                MenuEntry(id: "keep-worker", title: "Keep Worker", systemImage: "arrow.uturn.backward") {
                    actions.keepWorker(of: session)
                })
        }
        if let session, case .worker = session.checkout, session.workspace != nil {
            entries.append(
                MenuEntry(id: "delete-worker", title: "Delete Worker…", systemImage: "trash.square", role: .danger) {
                    actions.confirmDeleteWorker(of: session)
                })
        }
        return entries
    }
}

/// A chat's menu as a sidebar row's context menu (the system's: a context menu is a system presentation).
struct ChatMenuItems: View {
    let store: Store
    let chat: ChatEntry
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        ForEach(ChatMenu.entries(store: store, chat: chat, actions: actions)) { entry in
            Button(entry.title, systemImage: entry.systemImage ?? "circle", action: entry.run)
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
        // The box's text stays on this device until it's sent: a chat has no session to keep a draft under yet.
        let draft = PromptDraft(
            target: .session(chat.session?.key ?? 0), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
        _draft = State(initialValue: draft)
        _images = State(initialValue: DraftImages(store: store, draft: draft))
    }

    var body: some View {
        VStack(spacing: theme.space.m) {
            PitonEmptyState(title, symbol: .system(ChatSymbol.name(chat.scope) ?? "bubble.left"), hint: hint)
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
                store: store, draft: draft, images: images, placeholder: "Message \(chat.name)\u{2026}",
                state: sending ? .disabled : .enabled, send: .first { text in send(text) }
            ) {
                // The chat's models, its own or the followed default: every session it starts runs with them.
                ModelControls(
                    store: store, source: .chat(chat.chat), project: chat.scope.project, choice: chat.models.choice,
                    chat: (.init(chat), { request { try await store.chooseChatModels(chat.chat, .default) } })
                ) { pick in
                    request { try await store.chooseChatModels(chat.chat, .own(pick.choice)) }
                }
                // A parent's chat's gates: what its own work waits for ("drive this Epic unattended"), kept until
                // changed. The Assistant's and a project's chat have none.
                if let chatGates = chat.gates {
                    GatesControl(gates: chatGates) { gates in
                        request { try await store.setChatGates(chat.chat, gates) }
                    }
                }
            }
            .padding(.horizontal)
            .inConversationColumn()
            .padding(.vertical, theme.space.s)
        }
        .task(id: chat.chat) { await readWorkflows() }
    }

    private var title: String { chat.name }

    /// What the chat is for, and that nothing runs until the first message.
    private var hint: String {
        let starts = "The agent starts with your first message."
        switch chat.scope {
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
        guard case .project(let source) = chat.scope else { return }
        switch try? await store.openProject(source) {
        case .ready(let project)?: workflows = project.workflows
        case .trustNeeded?, nil: workflows = nil
        }
    }

    /// Sends the box's text (or Set up Piton's prompt) through the chat. A trust question comes first when the project
    /// needs one; once answered, the message goes again.
    private func send(_ text: String) {
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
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

    private func askTrust(_ needed: TrustNeeded, then text: String) {
        guard let project = chat.scope.project else { return }
        actions.dialog = .trust(needed) { decision in
            actions.dialog = nil
            guard let decision else { return }
            request {
                try await store.decideTrust(workspace: project, decision, grants: needed.grants)
                send(text)
            }
        }
    }
}
