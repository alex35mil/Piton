import PitonKit
import SwiftUI

/// A project's history: every stopped conversation, newest first, recorded by Piton or found in pi's session files
/// (older sessions, ones run outside Piton), the archived ones whose worker was deleted, and the parents' chats whose
/// worker was deleted. Resuming a session starts pi on it and opens it; restoring a chat lists it again and opens it.
/// `done` gets what to show, or nil. Each can be deleted for good.
struct ProjectHistoryView: View {
    @Environment(\.theme) private var theme
    let store: Store
    let project: String
    let name: String
    let done: (SessionScreen?) -> Void
    @State private var sessions: [ProjectHistoryEntry] = []
    @State private var hasMore = false
    @State private var failed: String?
    /// Why the last resume, restore, or delete failed: cleared when the next one starts.
    @State private var failure: String?
    @State private var busy = false
    /// Whether the first page came (or failed).
    @State private var loaded = false
    /// The delete confirmation, over the sheet (the window's dialog would be behind it).
    @State private var dialog: ModalDialog?
    @Environment(\.typography) private var typography

    var body: some View {
        NavigationStack {
            PitonList {
                if let failed {
                    Label(failed, systemImage: "exclamationmark.triangle").foregroundStyle(theme.secondary)
                } else if !loaded {
                    PitonSpinner(.header, tone: .accent, label: "Loading")
                } else if sessions.isEmpty {
                    Text("No stopped sessions").foregroundStyle(theme.secondary)
                }
                if let failure {
                    PitonBanner(failure, role: .danger, style: .row)
                }
                ForEach(sessions) { session in
                    HStack {
                        row(session)
                        Spacer()
                        switch session {
                        case .session, .file:
                            Button("Resume") { Task { await resume(session) } }
                                .buttonStyle(PitonButton(.outline, size: .s))
                                .disabled(busy)
                        case .chat:
                            Button("Restore") { Task { await resume(session) } }
                                .buttonStyle(PitonButton(.outline, size: .s))
                                .disabled(busy)
                        case .archived:
                            EmptyView()
                        }
                        Button("Delete", systemImage: "trash", role: .destructive) { confirmDelete(session) }
                            .buttonStyle(PitonButton(.glyph, role: .danger))
                            .disabled(busy)
                    }
                }
                if hasMore {
                    Button("Load More") { Task { await load(more: true) } }
                        .buttonStyle(PitonButton(.ghost, size: .s))
                        .disabled(busy)
                }
            }
            .barTitle("\(name) History", phone: .inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { done(nil) }
                        .buttonStyle(PitonButton(.ghost, role: .quiet))
                }
                .sharedBackgroundVisibility(.hidden)
            }
            .task { await load(more: false) }
        }
        .modalDialog(dialog)
        // A sheet sizes to its content on the Mac, and a List has none of its own: without a size it shows empty.
        #if os(macOS)
            .frame(minWidth: 480, idealWidth: 560, minHeight: 360, idealHeight: 520)
        #endif
    }

    /// Asks before deleting `session` for good, over the sheet.
    private func confirmDelete(_ session: ProjectHistoryEntry) {
        let close = { dialog = nil }
        dialog = ModalDialog(
            PitonDialog(
                title: session.deleteQuestion,
                message: "\(session.title.map { "“\($0)”" } ?? "It") and its conversation are deleted for good. "
                    + "This can't be undone.",
                actions: [
                    DialogAction(title: "Delete", role: .danger, primary: true) {
                        close()
                        Task { await delete(session) }
                    }
                ],
                content: EmptyView(), cancel: close),
            cancel: close)
    }

    private func row(_ session: ProjectHistoryEntry) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(session.title ?? "Untitled").lineLimit(1)
            HStack(spacing: 8) {
                switch session {
                case .session(_, _, let checkout, _, _):
                    Text(checkout.label)
                case .archived(_, _, let worker, _, _):
                    Text("archived · \(worker)")
                case .file(_, _, let checkout, _):
                    Text(checkout.label)
                    Text("pi session")
                case .chat(_, _, let parent, _, _):
                    Text("\(parent?.label ?? "Parent") chat · worker deleted")
                }
            }
            .font(typography.data(.caption))
            .foregroundStyle(theme.secondary)
            if let flag = session.flag { FlagLine(flag: flag, lines: 2) }
        }
    }

    private func load(more: Bool) async {
        busy = true
        defer {
            busy = false
            loaded = true
        }
        do {
            let page = try await store.projectHistory(project, before: more ? sessions.last?.updatedAt : nil)
            sessions = (more ? sessions : []) + page.sessions
            hasMore = page.hasMore
            failed = nil
        } catch {
            failed = String(describing: error)
        }
    }

    private func resume(_ session: ProjectHistoryEntry) async {
        await request {
            switch session {
            case .session(let key, _, _, _, _):
                try await store.resume(key)
                done(.session(key))
            case .file(let file, _, _, _):
                done(.session(try await store.resume(project: project, file: file)))
            case .chat(let chat, _, _, _, _):
                try await store.restoreChat(chat)
                done(.chat(chat))
            case .archived:
                break
            }
        }
    }

    private func delete(_ session: ProjectHistoryEntry) async {
        await request {
            switch session {
            case .session(let key, _, _, _, _), .archived(let key, _, _, _, _): try await store.deleteSession(key)
            case .file(let file, _, _, _): try await store.deleteSessionFile(project: project, file: file)
            case .chat(let chat, _, _, _, _): try await store.deleteChat(chat)
            }
            sessions.removeAll { $0.id == session.id }
        }
    }

    /// Runs a resume, restore, or delete, busy meanwhile; a failure shows above the list until the next one.
    private func request(_ body: () async throws -> Void) async {
        busy = true
        failure = nil
        defer { busy = false }
        do {
            try await body()
        } catch {
            failure = String(describing: error)
        }
    }
}

extension ProjectHistoryEntry {
    /// The delete confirmation's question.
    fileprivate var deleteQuestion: String {
        switch self {
        case .session, .archived, .file: "Delete this session?"
        case .chat: "Delete this chat?"
        }
    }
}
