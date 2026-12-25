import PitonKit
import SwiftUI

/// The worker deletion's confirmation, in the window's dialog: what the deletion stops, archives, and loses, from the
/// host's check, and for a parent's worker each child's worker deleted with it. Plain when nothing else is affected;
/// otherwise each affected thing is named and the confirm button warns. It closes once the host accepts the deletion,
/// which goes on there and shows in the session list; also when the worker is being deleted already, or gone. Deleting
/// with a stale check is refused by the host, and the dialog checks again.
struct DeleteWorkerDialog: View {
    let store: Store
    /// The worker's folder.
    let path: String
    /// The session asking: it isn't "another" session in the summary.
    let current: SessionKey?
    let done: () -> Void
    @State private var check: WorkerDeleteCheck?
    @State private var failed: String?
    @State private var deleteSessions = false
    @State private var busy = false
    @Environment(\.theme) private var theme

    var body: some View {
        PitonDialog(
            title: "Delete Worker",
            actions: [
                DialogAction(
                    title: affected ? "Delete Anyway" : "Delete", role: .danger, primary: true,
                    disabled: check == nil || busy
                ) { Task { await delete() } }
            ],
            content: content,
            cancel: done
        )
        .task { await load() }
    }

    /// Whether the deletion touches anything besides the asking session: other sessions, unsaved work, or children's
    /// workers.
    private var affected: Bool {
        guard let check else { return false }
        return !check.leftovers.isEmpty || check.sessions.contains { $0.key != current } || !check.children.isEmpty
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            if let failed {
                PitonBanner(failed, role: .danger, style: .row)
            }
            if let check {
                sections(check)
            } else if failed == nil {
                PitonSpinner(.header, tone: .accent, label: "Loading")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private func sections(_ check: WorkerDeleteCheck) -> some View {
        PitonSection {
            PitonSettingRow(check.worker.label ?? check.worker.name, description: check.worker.path)
        }
        if let chat = check.chat {
            PitonSection(
                "This chat moves to the project's History",
                footer: "Its conversation is kept, whatever happens to the sessions. Restore it from History to go on."
            ) {
                PitonSettingRow(chat.name)
            }
        }
        let others = check.sessions.filter { $0.key != current }
        let stopping = others.filter { $0.fate == .stops }
        if !stopping.isEmpty {
            PitonSection("These sessions are running and will stop") {
                ForEach(stopping) { PitonSettingRow($0.title ?? "Session \($0.key)") }
            }
            .headerRole(.warning)
        }
        let kept = others.filter { $0.fate != .stops }
        if !kept.isEmpty {
            PitonSection(deleteSessions ? "These sessions are deleted" : "These sessions move to the project's History")
            {
                ForEach(kept) { session in
                    switch session.fate {
                    case .removed:
                        PitonSettingRow(session.title ?? "Session \(session.key)", value: "no conversation")
                    case .stops, .archived:
                        PitonSettingRow(session.title ?? "Session \(session.key)")
                    }
                }
            }
        }
        if !check.leftovers.isEmpty {
            PitonSection("Work that will be lost") {
                ForEach(Array(check.leftovers.enumerated()), id: \.offset) { _, line in PitonSettingRow(line) }
            }
            .headerRole(.danger)
        }
        if !check.children.isEmpty {
            PitonSection(
                "These child workers are deleted too (\(check.children.count))",
                footer: "Their running sessions stop, and their uncommitted changes and unpushed commits are lost."
            ) {
                ForEach(check.children) { child in childRow(child) }
            }
            .headerRole(.danger)
        }
        if !check.sessions.isEmpty || check.children.contains(where: { !$0.sessions.isEmpty }) {
            PitonSection(
                footer: deleteSessions
                    ? "Their conversations are deleted for good."
                    : "Their conversations stay in the project's History, archived."
            ) {
                PitonSettingRow(
                    "Delete All Worker Sessions",
                    trailing: .control(
                        Toggle("Delete All Worker Sessions", isOn: $deleteSessions)
                            .toggleStyle(PitonToggle())
                            .labelsHidden()))
            }
        }
    }

    /// One child's worker: its item and name, whether its work may be unfinished, and what deleting it stops and loses.
    private func childRow(_ child: WorkerDeleteCheck.Child) -> some View {
        var notes: [SettingNote] = []
        if child.unfinished { notes.append(.note("Not done", .warning)) }
        let running = child.sessions.filter { $0.fate == .stops }
        if !running.isEmpty {
            let titles = running.map { $0.title ?? "Session \($0.key)" }.joined(separator: ", ")
            notes.append(.note("Stops: \(titles)", .warning))
        }
        if let chat = child.chat { notes.append(.note("Chat \(chat.name) moves to History", nil)) }
        notes += child.leftovers.map { .note($0, .danger) }
        return PitonSettingRow(
            [child.reference, child.worker.label ?? child.worker.name].compactMap { $0 }.joined(separator: " "),
            notes: notes)
    }

    private func load() async {
        do {
            switch try await store.workerDeleteCheck(path) {
            case .ready(let ready):
                check = ready
                failed = nil
            case .deleting, .gone: done()
            }
        } catch {
            failed = String(describing: error)
        }
    }

    private func delete() async {
        guard let check else { return }
        busy = true
        defer { busy = false }
        do {
            switch try await store.deleteWorker(check, deleteSessions: deleteSessions) {
            case .accepted: done()
            case .changed:
                // Checked again first: a reload that worked clears the failure, so the reason is said after it.
                await load()
                if failed == nil {
                    failed = "The worker changed since this was shown. Check what's listed now and confirm again."
                }
            case .refused(let message): failed = message
            }
        } catch {
            failed = String(describing: error)
        }
    }
}
