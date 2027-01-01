import PitonKit
import SwiftUI

/// What a session menu is for: a standalone session or a thread, a chat (whose session is reached only through it), or a
/// conversation the session list doesn't have, which is only read.
enum SessionMenuTarget: Hashable {
    case session(SessionKey)
    case chat(ChatID)
    case past(PastConversation)
}

/// What can be done to a session or a chat: one list, wherever it's shown (a sidebar row's context menu, the "…" menu
/// of its screen, the session action picker). It's read from the store each time, so it's what applies now. Each entry
/// acts through the window's actions (confirmations included) or the store. An entry that asks first (a dialog, a
/// confirmation) ends with …. Related entries are a section (`Group`); a session in a worker ends with the worker's, titled
/// with its name.
///
/// A chat is always there and the daemon names it: it has no rename or delete, and stopping it doesn't ask, since its next
/// message resumes it.
///
/// While its worker is being deleted, nothing is done to a session. After a deletion that failed, the worker is kept or
/// deleted again; after one that left files, they can only be tried again.
@MainActor
enum SessionMenu {
    /// The sections without a title, in order.
    private enum Group: String {
        /// What to look at beside the conversation: its context, files, and changes.
        case views
        /// The session or chat itself: its name, memory, unread mark, and flag.
        case identity
        /// Its pi and its context: clearing, compacting, restarting, stopping, resuming, and deleting.
        case lifecycle
    }

    private static func group(_ group: Group, _ entries: [MenuEntry]) -> [MenuEntry] {
        entries.map { entry in
            var entry = entry
            entry.section = .untitled(group.rawValue)
            return entry
        }
    }

    /// The entries for `target`, in order; none once it's gone.
    static func entries(for target: SessionMenuTarget, actions: ActionHandler) -> [MenuEntry] {
        switch target {
        case .session(let key):
            guard let session = actions.store.entry(key) else { return [] }
            if let deletion = deletion(session, actions) { return group(.lifecycle, deletion) }
            let rename = MenuEntry(id: "rename", title: "Rename\u{2026}", systemImage: "pencil") {
                actions.rename(session)
            }
            let stop = MenuEntry(id: "stop", title: "Stop Session\u{2026}", systemImage: "stop.fill") {
                actions.confirmStop(session)
            }
            return group(
                .views,
                context(session, actions) + find(key, actions) + explorer(session, actions)
                    + mockups(session, actions))
                + group(
                    .identity,
                    [rename] + floating(.session(key), actions) + unread(session, actions) + flag(session, actions))
                + group(.lifecycle, run(session, actions, stop: stop) + delete(session, actions))
                + projectApps(session, actions) + worker(session, actions)
        case .chat(let id):
            guard let chat = actions.store.chat(id) else { return [] }
            let own = memory(chat, actions) + floating(.chat(id), actions)
            // Before its first message there's nothing else to act on.
            guard let session = chat.session else { return group(.identity, own) }
            if let deletion = deletion(session, actions) { return group(.identity, own) + group(.lifecycle, deletion) }
            let store = actions.store
            let stop = MenuEntry(id: "stop", title: "Stop Session", systemImage: "stop.fill") {
                actions.run("Chat didn't stop") { try await store.stopChat(id) }
            }
            return group(
                .views,
                context(session, actions) + find(session.key, actions) + explorer(session, actions)
                    + mockups(session, actions))
                + group(.identity, own + unread(session, actions) + flag(session, actions))
                + group(.lifecycle, clear(chat, actions) + run(session, actions, stop: stop))
                + projectApps(session, actions) + worker(session, actions)
        case .past(let past):
            return group(.views, find(past.session, actions)) + group(.lifecycle, resume(past, actions))
        }
    }

    /// A pi file's conversation becomes a session, while its checkout is there.
    private static func resume(_ past: PastConversation, _ actions: ActionHandler) -> [MenuEntry] {
        switch past.stopped {
        case .file(let file, let project, resumable: true):
            return [
                MenuEntry(id: "resume", title: "Resume", systemImage: "play") {
                    actions.run("Session didn't resume") {
                        try await actions.resume(file: file, of: project, from: past.session)
                    }
                }
            ]
        case .file(_, _, resumable: false), .archived, .session: return []
        }
    }

    /// All there is to do to a session whose worker is being deleted or isn't whole any more; nil for any other.
    private static func deletion(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry]? {
        switch session.state {
        case .deleting: []
        case .clearFailed:
            [
                MenuEntry(id: "clear-worker", title: "Retry Removing Files", systemImage: "arrow.clockwise") {
                    actions.clearWorker(of: session)
                }
            ]
        case .creating, .live, .failed, .stopped, .deleteFailed: nil
        }
    }

    /// On touch, the side panel of a live session on screen; the Mac's is always shown.
    private static func context(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        switch actions.store.device {
        case .mac: return []
        case .iphone, .ipad:
            guard session.live != nil, actions.selection == session.key else { return [] }
            return [
                MenuEntry(id: "context", title: "Context", systemImage: "sidebar.right") {
                    withAnimation(.easeOut(duration: 0.2)) { actions.contextShown = true }
                }
            ]
        }
    }

    /// On touch, the find bar over the conversation on screen: the way in without a keyboard. The Mac has it in its Edit
    /// menu.
    private static func find(_ session: SessionKey, _ actions: ActionHandler) -> [MenuEntry] {
        switch actions.store.device {
        case .mac: return []
        case .iphone, .ipad:
            guard actions.conversationInFront == session else { return [] }
            return [
                MenuEntry(id: "find", title: "Find\u{2026}", systemImage: "magnifyingglass") {
                    actions.finder(session).open()
                }
            ]
        }
    }

    /// The explorer over a live session on screen: the way in without a keyboard.
    private static func explorer(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        guard session.live != nil, actions.selection == session.key, actions.floating == nil else { return [] }
        return [
            MenuEntry(id: "files", title: "Files", systemImage: "folder") { actions.explore(.files) },
            MenuEntry(id: "changes", title: "Changes", systemImage: "plusminus") { actions.explore(.changes) },
        ]
    }

    /// What the agent showed, in the Review Panel, for the session on screen.
    private static func mockups(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        guard session.previews != nil, actions.selection == session.key, actions.floating == nil else { return [] }
        return [
            MenuEntry(id: "review-panel", title: "Review Panel", systemImage: "interface.window.on.rectangle") {
                actions.openReviewPanel(.newest, of: session.key)
            }
        ]
    }

    private static func unread(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        guard !session.unread else { return [] }
        return [
            MenuEntry(id: "unread", title: "Mark as Unread", systemImage: "bell.badge") {
                actions.markUnread(session.key)
            }
        ]
    }

    /// One entry, whose dialog clears a flag too: the menu has to fit the smallest window whole.
    private static func flag(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        [
            MenuEntry(
                id: "flag", title: session.flag == nil ? "Flag\u{2026}" : "Edit or Clear Flag\u{2026}",
                systemImage: "flag"
            ) { actions.flag(session) }
        ]
    }

    /// What its state allows: `stop` and the other things done to a running pi, or getting one running.
    private static func run(_ session: SessionEntry, _ actions: ActionHandler, stop: MenuEntry) -> [MenuEntry] {
        let store = actions.store
        switch session.state {
        case .creating, .deleting, .clearFailed: return []
        case .deleteFailed:
            return [
                MenuEntry(id: "keep-worker", title: "Keep Worker", systemImage: "arrow.uturn.backward") {
                    actions.keepWorker(of: session)
                }
            ]
        case .live(let live):
            let restart = MenuEntry(id: "restart", title: "Restart Session", systemImage: "arrow.clockwise") {
                actions.restart(session)
            }
            switch live.status {
            case .idle:
                let compact = MenuEntry(
                    id: "compact", title: "Compact Context", systemImage: "arrow.down.right.and.arrow.up.left"
                ) { actions.compact(session.key) }
                return [compact, restart, stop]
            // pi's compaction would abort a running turn.
            case .working, .needsInput, .stopping: return [restart, stop]
            }
        case .stopped:
            return [
                MenuEntry(id: "resume", title: "Resume", systemImage: "play") {
                    actions.run("Session didn't resume") { try await store.resume(session.key) }
                }
            ]
        case .failed(.first, _, _, _):
            return [
                MenuEntry(id: "discard", title: "Discard", systemImage: "xmark") {
                    actions.run("Discard didn't run") { try await store.discardSession(session.key) }
                }
            ]
        case .failed(.resume, _, _, _):
            return [
                MenuEntry(id: "cancel-resume", title: "Cancel Resume", systemImage: "xmark") {
                    actions.run("Resume didn't cancel") { try await store.discardSession(session.key) }
                }
            ]
        }
    }

    private static func delete(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        switch session.state {
        case .creating, .live, .deleting, .deleteFailed, .clearFailed: return []
        case .failed, .stopped:
            return [
                MenuEntry(id: "delete", title: "Delete Session\u{2026}", systemImage: "trash", role: .danger) {
                    actions.confirmDelete(session)
                }
            ]
        }
    }

    /// What can be done to each of the session's project apps now. They come with the session's context, so a session no
    /// window here watches has none.
    private static func projectApps(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        (actions.store.contexts[session.key]?.projectApps ?? []).flatMap { run in
            run.actions(from: actions.store.endpoint).map { action in
                MenuEntry(
                    id: "project-app-\(run.name)-\(action.rawValue)", title: action.title(of: run),
                    systemImage: action.symbol, section: .titled(SessionWidget.apps.title)
                ) { actions.act(action, on: run, of: session.key) }
            }
        }
    }

    /// The worker's, once it exists.
    private static func worker(_ session: SessionEntry, _ actions: ActionHandler) -> [MenuEntry] {
        switch session.checkout {
        case .worker(let name) where session.workspace != nil:
            guard let project = session.project?.path else { return [] }
            let section = MenuSection.Key.titled("Worker \(name)")
            return [
                MenuEntry(id: "new-session", title: "New Session Here", systemImage: "plus", section: section) {
                    actions.newPrompt(in: name, project: project)
                },
                MenuEntry(
                    id: "delete-worker", title: "Delete Worker\u{2026}", systemImage: "trash", role: .danger,
                    section: section
                ) { actions.confirmDeleteWorker(of: session) },
            ]
        case .source, .newWorker, .worker: return []
        }
    }

    private static func memory(_ chat: ChatEntry, _ actions: ActionHandler) -> [MenuEntry] {
        [
            MenuEntry(id: "memory", title: "Edit Memory\u{2026}", systemImage: "books.vertical") {
                actions.editingMemory = chat
            }
        ]
    }

    /// Not for what's on screen already, in the window or in the floating panel.
    private static func floating(_ screen: SessionScreen, _ actions: ActionHandler) -> [MenuEntry] {
        guard !actions.isShown(screen) else { return [] }
        return [
            MenuEntry(id: "floating", title: "Open Floating", systemImage: "rectangle.stack") { actions.float(screen) }
        ]
    }

    /// The Assistant's or a project's: a parent's chat keeps one session.
    private static func clear(_ chat: ChatEntry, _ actions: ActionHandler) -> [MenuEntry] {
        guard chat.subject.rotates else { return [] }
        return [
            MenuEntry(id: "clear", title: "Clear Context\u{2026}", systemImage: "eraser") { actions.confirmClear(chat) }
        ]
    }
}

/// A session menu's entries as a system menu's items: a sidebar row's context menu, and iOS's navigation bar.
struct SessionMenuItems: View {
    let target: SessionMenuTarget
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        ForEach(MenuSection.sections(SessionMenu.entries(for: target, actions: actions))) { section in
            if let title = section.title {
                Section(title) { items(section.entries) }
            } else {
                Section { items(section.entries) }
            }
        }
    }

    private func items(_ entries: [MenuEntry]) -> some View {
        ForEach(entries) { entry in
            Button(
                entry.title, systemImage: entry.systemImage ?? "circle",
                role: entry.role == .danger ? .destructive : nil, action: entry.run)
        }
    }
}
