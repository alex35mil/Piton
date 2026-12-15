import PitonKit
import SwiftUI

/// A chat in the detail column, under the chat's own bar (`ChatBar`: its name, and its menu). Once it has a session,
/// that session's screen in any state (`SessionView` over its key, without the session's own bar): its conversation
/// while live, its progress while starting, Resume when stopped; its messages go through the chat (`chat.send`).
/// Before its first message, the chat's own screen (`ChatStart`).
struct ChatView: View {
    let store: Store
    let chat: ChatEntry

    var body: some View {
        VStack(spacing: 0) {
            ChatBar(store: store, chat: chat)
            PitonDivider()
            ChatContent(store: store, chat: chat)
        }
    }
}

/// A chat's bar: its symbol and name, and its menu (`ChatMenu`) behind a glyph, in the window's menu.
private struct ChatBar: View {
    let store: Store
    let chat: ChatEntry
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @State private var anchor: CGRect = .zero

    var body: some View {
        HStack(spacing: theme.space.s) {
            ChatSymbol(scope: chat.scope)
            Text(chat.name)
                .font(typography.content(.headline))
                .foregroundStyle(theme.text)
                .lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            Spacer()
            Button("Chat Actions", systemImage: "ellipsis") {
                let entries = ChatMenu.entries(store: store, chat: chat, actions: actions)
                actions.menu = WindowMenu(
                    anchor: anchor, side: .below,
                    content: AnyView(PitonMenuList(entries: entries, close: { actions.menu = nil })))
            }
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                anchor = $0
            }
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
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

/// What can be done to a chat: its memory, the floating chat on it, Clear Context (an app's or project's that ran), and
/// Stop while it runs. A chat is always there: no rename, discard, or delete; its session resumes with its next
/// message. The chat's bar shows them in the window's menu, a sidebar row in its context menu (`ChatMenuItems`).
enum ChatMenu {
    @MainActor static func entries(store: Store, chat: ChatEntry, actions: ActionHandler) -> [MenuEntry] {
        var entries = [
            MenuEntry(id: "memory", title: "Edit Memory…", systemImage: "brain") { actions.editingMemory = chat },
            MenuEntry(id: "floating", title: "Open Floating", systemImage: "rectangle.on.rectangle") {
                actions.floating = chat.chat
            },
        ]
        if chat.scope.rotates, chat.session != nil {
            entries.append(
                MenuEntry(id: "clear", title: "Clear Context…", systemImage: "eraser") { actions.confirmClear(chat) })
        }
        if chat.live != nil {
            entries.append(
                MenuEntry(id: "stop", title: "Stop", systemImage: "stop", role: .danger) {
                    actions.run("Chat didn't stop") { try await store.stopChat(chat.chat) }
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
            PitonEmptyState(title, symbol: .system(chat.scope == .app ? "sparkle" : "bubble.left"), hint: hint)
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
                // The chat's gates: what its own work waits for ("drive this Epic unattended"), kept until changed.
                GatesControl(gates: chat.gates) { gates in request { try await store.setChatGates(chat.chat, gates) } }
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
