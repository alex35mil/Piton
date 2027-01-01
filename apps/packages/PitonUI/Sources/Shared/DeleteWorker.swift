import PitonKit
import SwiftUI

/// The worker deletion's confirmation, in the window's dialog: which worker, then a block for each thing the deletion
/// touches, the worst first (work that would be lost, a parent's children's workers, the sessions, a parent's chat).
/// Color is only for what needs attention: a finished worker's has none. When something does, the button reads Delete
/// Anyway instead of Delete. Its steps are `DeleteWorkerFlow`'s.
struct DeleteWorkerDialog: View {
    /// The worker's folder.
    let path: String
    /// The session on screen: its row says so.
    let current: SessionKey?
    let close: () -> Void
    @State private var flow: DeleteWorkerFlow
    /// The lists shown whole.
    @State private var unfolded: Set<LostKind> = []
    @Environment(\.theme) private var theme

    /// What's listed apart in the work that would be lost, so many files never hide the commits.
    private enum LostKind { case files, commits }

    /// How many files, and commits, show before the rest is behind a button.
    private static let folded = 5

    init(path: String, current: SessionKey?, flow: DeleteWorkerFlow, close: @escaping () -> Void) {
        self.path = path
        self.current = current
        self.close = close
        _flow = State(initialValue: flow)
    }

    var body: some View {
        let step = flow.step
        PitonDialog(
            title: title(step), subject: subject, message: message(step), actions: [action(step)],
            content: content(step), footer: footer(step), cancel: DialogCancel(title: dismiss(step), run: close)
        )
        .task { await flow.start() }
        .onDisappear { flow.hide() }
    }

    private var subject: DialogSubject {
        let folders = path.split(separator: "/")
        // The folder as people know it: by its project.
        return DialogSubject(
            name: flow.worker?.title ?? folders.last.map(String.init) ?? path,
            location: folders.suffix(2).joined(separator: "/"))
    }

    private func title(_ step: DeleteWorkerFlow.Step) -> String {
        switch step {
        case .checking, .sending, .confirm(_, changed: false): "Delete worker?"
        case .confirm(_, changed: true): "Worker changed. Still delete it?"
        case .uncheckable: "Can't check worker"
        case .refused: DeleteWorkerFlow.notDeleted
        case .unanswered: DeleteWorkerFlow.maybeDeleted
        }
    }

    private func message(_ step: DeleteWorkerFlow.Step) -> String? {
        switch step {
        case .checking, .sending, .confirm(_, changed: false): nil
        case .confirm(_, changed: true): "Nothing was deleted. This is what deleting it does now."
        case .uncheckable: "Nothing was deleted."
        case .refused: "The worker and its sessions are as they were."
        case .unanswered: DeleteWorkerFlow.unansweredMessage
        }
    }

    private func action(_ step: DeleteWorkerFlow.Step) -> DialogAction {
        switch step {
        case .checking: DialogAction(title: "Delete", role: .danger, primary: true, disabled: true) {}
        case .confirm(let check, _):
            DialogAction(
                title: check.needsAttention ? "Delete Anyway" : "Delete", role: .danger, primary: true
            ) { Task { await flow.delete() } }
        case .sending: DialogAction(title: "Deleting\u{2026}", role: .danger, primary: true, disabled: true) {}
        case .uncheckable, .refused: DialogAction(title: "Try Again", primary: true) { Task { await flow.again() } }
        case .unanswered: DialogAction(title: "Check Again", primary: true) { Task { await flow.again() } }
        }
    }

    /// Hide while the request is on its way: closing the dialog doesn't take it back.
    private func dismiss(_ step: DeleteWorkerFlow.Step) -> String {
        switch step {
        case .checking, .confirm: "Cancel"
        case .sending: "Hide"
        case .uncheckable, .refused, .unanswered: "Close"
        }
    }

    private func content(_ step: DeleteWorkerFlow.Step) -> some View {
        VStack(alignment: .leading, spacing: theme.space.m) {
            switch step {
            case .checking:
                HStack(spacing: theme.space.s) {
                    PitonSpinner(.inline, tone: .accent, label: "Checking")
                    Text("Checking what would be lost\u{2026}")
                        .font(theme.typography.content(.callout))
                        .foregroundStyle(theme.secondary)
                }
            case .confirm(let check, _), .sending(let check): blocks(check)
            case .uncheckable(let reason), .refused(let reason): PitonBanner(reason, role: .danger, style: .row)
            case .unanswered: EmptyView()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: What the deletion touches

    @ViewBuilder private func blocks(_ check: WorkerDeleteCheck) -> some View {
        let lost = LostWork(check)
        if !lost.isEmpty {
            PitonDialogBlock(lost.caption, role: .danger) {
                rows(lost.unsure)
                rows(lost.files, kind: .files, noun: "Files")
                rows(lost.edits)
                rows(lost.commits, kind: .commits, noun: "Commits")
            }
        }
        if !check.children.isEmpty {
            PitonDialogBlock(
                "Child workers deleted too", role: check.children.contains(where: \.needsAttention) ? .warning : .quiet
            ) {
                ForEach(check.children) { child in
                    PitonDialogRow(
                        title: .name(child.title), note: child.unfinished ? "not done" : "done",
                        role: child.unfinished ? .warning : .quiet,
                        details: child.details(deleting: flow.deleteSessions))
                }
            }
        }
        if !check.sessions.isEmpty {
            // The flagged ones leave the list, though the user meant to come back to them, and an unsent prompt is lost.
            PitonDialogBlock("Sessions", role: check.sessions.allSatisfy(\.warnings.isEmpty) ? .quiet : .warning) {
                // The one on screen first.
                ForEach(check.sessions.filter { $0.key == current } + check.sessions.filter { $0.key != current }) {
                    let becomes = $0.becomes(deleting: flow.deleteSessions)
                    PitonDialogRow(
                        title: .name($0.name), note: becomes.text, role: becomes.role,
                        details: ($0.key == current ? [PitonDialogRow.Detail(text: "This session")] : [])
                            + $0.warnings)
                }
            }
        }
        if let chat = check.chat {
            PitonDialogBlock("Chat", role: chat.flag == nil ? .quiet : .warning) {
                PitonDialogRow(
                    title: .name(chat.name), note: chat.becomes.text, role: chat.becomes.role,
                    details: chat.flag?.details ?? [])
            }
        }
    }

    private func rows(_ rows: [LostWork.Row]) -> some View {
        ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
            PitonDialogRow(title: row.title, note: row.note, role: row.role, details: row.details)
        }
    }

    /// The first of `list`, then a button for the rest; past what the host listed, how many there are.
    @ViewBuilder private func rows(_ list: LostWork.List, kind: LostKind, noun: String) -> some View {
        let whole = unfolded.contains(kind) || list.total <= Self.folded
        let shown = whole ? list.rows : Array(list.rows.prefix(Self.folded))
        rows(shown)
        if whole, list.total > shown.count {
            PitonDialogRow(title: .name("And \(list.total - shown.count) more"))
        } else if !whole {
            Button("Show \(list.total - shown.count) More \(noun)") { unfolded.insert(kind) }
                .buttonStyle(PitonButton(.ghost, size: .s))
        }
    }

    @ViewBuilder private func footer(_ step: DeleteWorkerFlow.Step) -> some View {
        switch step {
        case .confirm(let check, _) where check.hasSessions: sessionsSwitch(disabled: false)
        case .sending(let check) where check.hasSessions: sessionsSwitch(disabled: true)
        case .checking, .confirm, .sending, .uncheckable, .refused, .unanswered: EmptyView()
        }
    }

    private func sessionsSwitch(disabled: Bool) -> some View {
        @Bindable var flow = flow
        return HStack(spacing: theme.space.m) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Delete Sessions Too")
                    .font(theme.typography.content(.callout))
                    .foregroundStyle(theme.text)
                Text(
                    flow.deleteSessions
                        ? "Their conversations are deleted for good." : "Off: their conversations are archived."
                )
                .font(theme.typography.content(.footnote))
                .foregroundStyle(flow.deleteSessions ? theme.danger.fg : theme.secondary)
            }
            Spacer(minLength: 0)
            Toggle("Delete Sessions Too", isOn: $flow.deleteSessions)
                .toggleStyle(PitonToggle())
                .labelsHidden()
        }
        .disabled(disabled)
        .opacity(disabled ? theme.control.disabled : 1)
    }
}

/// The work deleting a worker loses, its children's workers' included, as the dialog's rows.
struct LostWork {
    struct Row {
        let title: PitonDialogRow.Title
        let note: String
        var role = Role.quiet
        var details: [PitonDialogRow.Detail] = []
    }

    /// The rows the host listed, and how many there are in all.
    struct List {
        var rows: [Row] = []
        var total = 0
    }

    /// Unpublished reviews, and what Git couldn't read.
    private(set) var unsure: [Row] = []
    private(set) var files = List()
    /// What agents still at work will change in the files listed.
    private(set) var edits: [Row] = []
    private(set) var commits = List()
    /// Something is there to lose, not only perhaps.
    private var certain = false

    init(_ check: WorkerDeleteCheck) {
        add(check.leftovers, of: nil, working: Self.working(check.sessions, check.chat))
        for child in check.children {
            add(child.leftovers, of: child.title, working: Self.working(child.sessions, child.chat))
        }
        certain = certain || files.total + commits.total > 0
    }

    var isEmpty: Bool { unsure.isEmpty && files.total + commits.total == 0 }

    var caption: String { certain ? "Work that will be lost" : "Work that may be lost" }

    private static func working(_ sessions: [WorkerDeleteCheck.Session], _ chat: WorkerDeleteCheck.Chat?) -> Bool {
        sessions.contains { $0.now == .working } || chat?.now == .working
    }

    /// `owner`: the child whose worker has them. `working`: an agent is at work in it.
    private mutating func add(_ leftovers: WorkerDeleteCheck.Leftovers, of owner: String?, working: Bool) {
        let owned = owner.map { [PitonDialogRow.Detail(text: $0)] } ?? []
        if let review = leftovers.review {
            certain = true
            unsure.append(
                Row(
                    title: .name("Incoming PR #\(review.number)"), note: "unpublished \(review.work)",
                    details: owned + [.init(text: "Publish, finish, or restore it through /pr to keep it.")]))
        }
        switch leftovers.changes {
        case .listed(let first, let total):
            files.total += total
            files.rows += first.map { file in
                Row(title: .data(file.title), note: file.change.note, details: owned)
            }
            if working, total > 0 {
                edits.append(
                    Row(
                        title: .name("Further edits"), note: "an agent is still working", role: .warning,
                        details: owned + [.init(text: "What it changes in these files from now on is lost too.")]))
            }
        case .unreadable(let message):
            unsure.append(Self.unreadable("Uncommitted changes", "git status", message, owned))
        }
        switch leftovers.commits {
        case .listed(let first, let total):
            commits.total += total
            commits.rows += first.map { commit in
                Row(title: .data(commit.subject), note: "commit \(commit.hash)", details: owned)
            }
        case .unreadable(let message):
            unsure.append(Self.unreadable("Unpushed commits", "git log", message, owned))
        }
    }

    private static func unreadable(
        _ what: String, _ command: String, _ message: String, _ owned: [PitonDialogRow.Detail]
    ) -> Row {
        Row(
            title: .name(what), note: "can't tell", role: .warning,
            details: owned + [.init(text: "\(command) failed: \(message)")])
    }
}

/// What a session or a chat is and becomes, `idle → archived`: colored only when that needs attention.
struct Becomes: Equatable {
    let text: String
    let role: Role
}

extension SessionFlag {
    /// Its line in the confirmation: what the user meant to come back for.
    fileprivate var details: [PitonDialogRow.Detail] {
        [PitonDialogRow.Detail(text: text, role: .warning)]
    }
}

extension WorkerDeleteCheck {
    /// Whether the deletion loses or interrupts something, or takes something the user flagged off the list: work that
    /// would be lost or can't be read, a busy or flagged session or chat, or a child's worker whose item isn't done.
    /// Finished ones don't count, however many go.
    var needsAttention: Bool {
        !LostWork(self).isEmpty || children.contains(where: \.needsAttention)
            || sessions.contains(where: \.needsAttention) || chat?.needsAttention == true
    }

    /// Whether there are sessions to delete with the worker.
    var hasSessions: Bool { !sessions.isEmpty || children.contains { !$0.sessions.isEmpty } }
}

extension WorkerDeleteCheck.Worker {
    var title: String { label ?? name }
}

extension WorkerDeleteCheck.Child {
    var title: String { [reference, worker.title].compactMap(\.self).joined(separator: " ") }

    var needsAttention: Bool {
        unfinished || sessions.contains(where: \.needsAttention) || chat?.needsAttention == true
    }

    /// What happens to its sessions and its chat.
    func details(deleting: Bool) -> [PitonDialogRow.Detail] {
        let ends =
            sessions.map { ($0.name, $0.becomes(deleting: deleting), $0.warnings) }
            + (chat.map { [("Its chat", $0.becomes, $0.flag?.details ?? [])] } ?? [])
        return ends.flatMap { name, becomes, warnings in
            [.init(text: "\(name): \(becomes.text)", role: becomes.role)] + warnings
        }
    }
}

extension WorkerDeleteCheck.Session {
    var name: String { title ?? "Session \(key)" }

    var needsAttention: Bool { now.isBusy || flag != nil || unsent }

    /// Why it's not one to lose lightly, a line each.
    var warnings: [PitonDialogRow.Detail] {
        let lost = PitonDialogRow.Detail(text: "Its box has an unsent prompt, which is lost", role: .warning)
        return (flag?.details ?? []) + (unsent ? [lost] : [])
    }

    func becomes(deleting: Bool) -> Becomes {
        switch (fate, deleting) {
        case (.archived, false): Becomes(text: "\(now.text) → archived", role: now.isBusy ? .warning : .quiet)
        case (.archived, true): Becomes(text: "\(now.text) → deleted", role: .danger)
        // It has no conversation: nothing is lost with it.
        case (.removed, _):
            Becomes(text: "\(now.isBusy ? now.text : "empty") → removed", role: now.isBusy ? .warning : .quiet)
        }
    }
}

extension WorkerDeleteCheck.Chat {
    var needsAttention: Bool { now.isBusy || flag != nil }

    /// Its conversation is the chat's: never deleted with the worker's sessions.
    var becomes: Becomes {
        let after =
            switch fate {
            case .history: "archived"
            case .stays: "stays in list"
            }
        return Becomes(text: "\(now.isBusy ? now.text : "open") → \(after)", role: now.isBusy ? .warning : .quiet)
    }
}

extension WorkerDeleteCheck.Now {
    /// Whether deleting the worker interrupts it.
    var isBusy: Bool {
        switch self {
        case .starting, .working, .needsInput, .stopping: true
        case .idle, .stopped: false
        }
    }

    var text: String {
        switch self {
        case .starting: "starting"
        case .idle: "idle"
        case .working: "working"
        case .needsInput: "waiting for you"
        case .stopping: "stopping"
        case .stopped: "stopped"
        }
    }
}

extension WorkerDeleteCheck.ChangedFile {
    var title: String {
        switch change {
        case .changed, .new, .newFolder, .deleted, .conflicted: path
        case .renamed(let from): "\(from) → \(path)"
        }
    }
}

extension WorkerDeleteCheck.ChangedFile.Change {
    var note: String {
        switch self {
        case .changed: "changed"
        case .new: "new file"
        case .newFolder: "new folder"
        case .deleted: "deleted"
        case .renamed: "renamed"
        case .conflicted: "conflict"
        }
    }
}
