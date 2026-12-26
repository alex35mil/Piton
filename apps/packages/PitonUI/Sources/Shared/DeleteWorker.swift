import PitonKit
import SwiftUI

/// The worker deletion's confirmation, in the window's dialog, from the host's check: its message says what goes and what
/// happens to the session asking and a parent's chat; under it, only what else is at stake, the worst first: work that
/// would be lost, a parent's children's workers, other sessions. Then its button reads Delete Anyway instead of Delete, so
/// an unusual deletion stands out where the user clicks. It closes once the host accepts the deletion, which goes
/// on there and shows in the session list; also when the worker is being deleted already, or gone. Deleting with a stale
/// check is refused by the host, and the dialog checks again.
struct DeleteWorkerDialog: View {
    let store: Store
    /// The worker's folder.
    let path: String
    /// The session asking: the message says what happens to it.
    let current: SessionKey?
    let done: () -> Void
    @State private var check: WorkerDeleteCheck?
    @State private var failed: String?
    @State private var deleteSessions = false
    @State private var busy = false
    @Environment(\.theme) private var theme

    var body: some View {
        PitonDialog(
            title: "Delete this worker?",
            message: check?.message(asking: current, deletingSessions: deleteSessions),
            actions: [
                DialogAction(
                    title: check?.affectsMore(than: current) == true ? "Delete Anyway" : "Delete", role: .danger,
                    primary: true, disabled: check == nil || busy
                ) { Task { await delete() } }
            ],
            content: content,
            cancel: done
        )
        .task { await load() }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            if let failed {
                PitonBanner(failed, role: .danger, style: .row)
            }
            if let check {
                stakes(check)
            } else if failed == nil {
                PitonSpinner(.header, tone: .accent, label: "Loading")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private func stakes(_ check: WorkerDeleteCheck) -> some View {
        if !check.leftovers.isEmpty {
            PitonDialogList("Work that will be lost", role: .danger) { leftovers(check.leftovers) }
        }
        if !check.children.isEmpty {
            PitonDialogList(
                "Child workers deleted too", role: .danger,
                note: check.children.contains { !$0.leftovers.isEmpty }
                    ? "The changes and commits listed under them are lost." : nil
            ) {
                VStack(alignment: .leading, spacing: theme.space.m) {
                    ForEach(check.children) { child in
                        VStack(alignment: .leading, spacing: theme.space.xs) { childLines(child) }
                    }
                }
            }
        }
        let others = check.sessions.filter { $0.key != current }
        if !others.isEmpty {
            PitonDialogList("Other sessions in it") {
                ForEach(others) { session in
                    line(
                        session.title ?? "Session \(session.key)", note: session.fate.note(deleting: deleteSessions),
                        role: session.fate.role)
                }
            }
        }
        if !check.sessions.isEmpty || check.children.contains(where: { !$0.sessions.isEmpty }) {
            PitonSection {
                PitonSettingRow(
                    "Delete Sessions Too",
                    description: "Their conversations are deleted for good, not kept in History.",
                    trailing: .control(
                        Toggle("Delete Sessions Too", isOn: $deleteSessions)
                            .toggleStyle(PitonToggle())
                            .labelsHidden()))
            }
        }
    }

    /// One child's worker: its item and name, whether its work may be unfinished, and what deleting it stops, moves to
    /// History, and loses.
    @ViewBuilder private func childLines(_ child: WorkerDeleteCheck.Child) -> some View {
        line(
            [child.reference, child.worker.label ?? child.worker.name].compactMap(\.self).joined(separator: " "),
            note: child.unfinished ? "not done" : nil, role: .warning)
        let running = child.sessions.filter { $0.fate == .stops }
        if !running.isEmpty {
            detail("Stops: " + running.map { $0.title ?? "Session \($0.key)" }.joined(separator: ", "))
        }
        if let chat = child.chat { detail("Chat “\(chat.name)” moves to History") }
        leftovers(child.leftovers)
    }

    /// Something named, and what happens to it across from it.
    private func line(_ title: String, note: String?, role: Role) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.space.m) {
            Text(title)
                .font(theme.typography.content(.callout))
                .foregroundStyle(theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            if let note {
                Text(note)
                    .font(theme.typography.content(.footnote))
                    .foregroundStyle(role.colors(theme).fg)
                    .layoutPriority(1)
            }
        }
    }

    private func detail(_ text: String) -> some View {
        Text(text).font(theme.typography.content(.footnote)).foregroundStyle(theme.secondary)
    }

    /// The host's lines: what kind of work follows ends with a colon; files and commits are data.
    private func leftovers(_ lines: [String]) -> some View {
        ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
            if line.hasSuffix(":") {
                detail(line)
            } else {
                Text(line.trimmingCharacters(in: .whitespaces))
                    .font(theme.typography.data(.caption))
                    .foregroundStyle(theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
        }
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

extension WorkerDeleteCheck {
    /// Whether the deletion touches anything besides the session `asking`: other sessions, unsaved work, or children's
    /// workers.
    func affectsMore(than asking: SessionKey?) -> Bool {
        !leftovers.isEmpty || sessions.contains { $0.key != asking } || !children.isEmpty
    }

    /// What goes, and what happens to the session `asking` and to a parent's chat: `deletingSessions` with the worker, or
    /// kept in History.
    func message(asking: SessionKey?, deletingSessions: Bool) -> String {
        // The folder as people know it: by its project.
        let folder = worker.path.split(separator: "/").suffix(2).joined(separator: "/")
        var sentences = ["“\(worker.label ?? worker.name)” and its clone, \(folder), are deleted."]
        if let own = sessions.first(where: { $0.key == asking }) {
            sentences.append("This session \(own.fate.sentence(deleting: deletingSessions)).")
        }
        if let chat {
            // A chat's conversation is the chat's: never deleted with the worker's sessions.
            sentences.append("The chat “\(chat.name)” moves to the project's History, where you can restore it.")
        }
        return sentences.joined(separator: " ")
    }
}

extension WorkerDeleteCheck.Fate {
    /// In a few words, across from the session's title.
    func note(deleting: Bool) -> String {
        switch (self, deleting) {
        case (.stops, false): "running, stops"
        case (.stops, true): "running, deleted"
        case (.archived, false): "moves to History"
        case (.archived, true): "deleted"
        case (.removed, _): "empty, removed"
        }
    }

    /// The note's color: a running session's stop is a warning.
    fileprivate var role: Role {
        switch self {
        case .stops: .warning
        case .archived, .removed: .quiet
        }
    }

    /// After "This session".
    fileprivate func sentence(deleting: Bool) -> String {
        switch (self, deleting) {
        case (.stops, false): "stops, and its conversation moves to the project's History"
        case (.archived, false): "moves to the project's History"
        case (.stops, true), (.archived, true): "is deleted with its conversation"
        case (.removed, _): "has no conversation yet and is removed"
        }
    }
}
