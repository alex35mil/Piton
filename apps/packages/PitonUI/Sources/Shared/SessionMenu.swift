import PitonKit
import SwiftUI

/// What can be done to a session, in a menu: the session view's toolbar and the list's context menu show the same
/// items. Each acts through the window's actions (confirmations included) or the store. An entry that asks first (a
/// dialog, a confirmation) ends with …; a session in a worker ends with the worker's entries, titled with its name.
/// Nothing can be done to one whose worker is being deleted.
struct SessionMenuItems: View {
    let store: Store
    let session: SessionEntry
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        switch session.state {
        case .deleting: Text("Deleting its worker\u{2026}")
        case .creating, .live, .failed, .stopped, .deleteFailed: items
        }
    }

    @ViewBuilder private var items: some View {
        Button("Rename\u{2026}", systemImage: "pencil") { actions.rename(session) }
        if !session.unread {
            Button("Mark as Unread", systemImage: "bell.badge") { actions.markUnread(session.key) }
        }
        switch session.state {
        case .live(let live):
            if live.status == .idle {
                Button("Compact Context", systemImage: "arrow.down.right.and.arrow.up.left") {
                    actions.compact(session.key)
                }
            }
            Button("Restart Session", systemImage: "arrow.clockwise") { actions.restart(session) }
            Button("Stop Session\u{2026}", systemImage: "stop.fill") { actions.confirmStop(session) }
        case .stopped:
            Button("Resume", systemImage: "play") {
                actions.run("Session didn't resume") { try await store.resume(session.key) }
            }
        case .failed(.first, _, _, _):
            Button("Discard", systemImage: "xmark") {
                actions.run("Discard didn't run") { try await store.discardSession(session.key) }
            }
        case .failed(.resume, _, _, _):
            Button("Cancel Resume", systemImage: "xmark") {
                actions.run("Resume didn't cancel") { try await store.discardSession(session.key) }
            }
        case .deleteFailed:
            Button("Keep Worker", systemImage: "arrow.uturn.backward") { actions.keepWorker(of: session) }
        case .creating, .deleting:
            EmptyView()
        }
        switch session.state {
        case .failed, .stopped:
            Divider()
            Button("Delete Session\u{2026}", systemImage: "trash", role: .destructive) {
                actions.confirmDelete(session)
            }
        case .creating, .live, .deleting, .deleteFailed:
            EmptyView()
        }
        switch session.checkout {
        case .worker(let name) where session.workspace != nil:
            Section("Worker \(name)") {
                Button("New Session Here", systemImage: "plus") {
                    actions.newPrompt(in: name, project: session.project)
                }
                Button("Delete Worker\u{2026}", systemImage: "trash.square", role: .destructive) {
                    actions.confirmDeleteWorker(of: session)
                }
            }
        case .source, .newWorker, .worker:
            EmptyView()
        }
    }
}
