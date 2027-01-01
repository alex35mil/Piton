import PitonKit
import SwiftUI

/// Refresh Credentials, in the window's dialog: choose the secrets the live sessions' fnox proxies use (or all), confirm
/// when some of their sessions are busy, then watch the host restart them once they're all idle. The host decides and
/// keeps the wait (`daemon.state`'s `credential_refresh`), so another device sees it too and can cancel it. Restarts keep
/// the conversation. The host's own tracker and forge tokens are read again with any refresh, and are reason enough for
/// one. Each step is the same dialog: its title, buttons, and sections follow the host's refresh and the
/// dialog's own (`Step`).
struct CredentialRefreshDialog: View {
    let store: Store
    let done: () -> Void
    @State private var listing: CredentialListing?
    @State private var failed: String?
    @State private var chosen: Set<String> = []
    @State private var all = true
    /// The busy sessions to confirm waiting for.
    @State private var busy: [CredentialSession]?
    @State private var sending = false
    /// How a refresh that didn't wait ended.
    @State private var finished: CredentialOutcome?
    @Environment(\.theme) private var theme

    /// What the dialog shows now.
    private enum Step {
        /// Choosing the secrets.
        case choose
        /// The host found busy sessions: wait for them?
        case confirmWait([CredentialSession])
        /// The host waits for these sessions to be idle.
        case waiting([CredentialSession])
        case restarting
        case finished(CredentialOutcome)
    }

    private var step: Step {
        if let finished { return .finished(finished) }
        switch store.daemon?.credentialRefresh ?? .none {
        case .waiting(_, let sessions): return .waiting(sessions)
        case .restarting: return .restarting
        case .none, .ended, .canceled:
            if let busy { return .confirmWait(busy) }
            return .choose
        }
    }

    var body: some View {
        let step = step
        PitonDialog(
            title: title(step), message: message(step), actions: actions(step),
            content: content(step), cancel: DialogCancel(title: dismiss(step), run: done)
        )
        .task { await load() }
    }

    private func title(_ step: Step) -> String {
        switch step {
        case .choose, .waiting, .restarting, .finished: "Refresh Credentials"
        case .confirmWait: "Wait for busy sessions?"
        }
    }

    private func message(_ step: Step) -> String? {
        switch step {
        case .choose, .waiting, .restarting, .finished: nil
        case .confirmWait(let sessions):
            "\(names(sessions)) \(sessions.count == 1 ? "is" : "are") in a turn or waiting for an answer. Every "
                + "session restarts once all of them are idle; nothing restarts before. You can cancel while it waits."
        }
    }

    private func actions(_ step: Step) -> [DialogAction] {
        switch step {
        case .choose:
            [
                DialogAction(title: "Refresh", primary: true, disabled: !canRefresh || sending) {
                    Task { await refresh(wait: false) }
                }
            ]
        case .confirmWait:
            [
                DialogAction(title: "Restart When Idle", primary: true, disabled: sending) {
                    Task { await refresh(wait: true) }
                }
            ]
        case .waiting:
            [DialogAction(title: "Cancel Refresh", role: .danger) { Task { await cancelRefresh() } }]
        case .restarting, .finished:
            []
        }
    }

    /// The dismissing button: Cancel before anything is sent (on the busy question too: nothing restarts), Hide while
    /// the host refreshes (it goes on without the dialog), Close once it's done.
    private func dismiss(_ step: Step) -> String {
        switch step {
        case .choose, .confirmWait: "Cancel"
        case .waiting, .restarting: "Hide"
        case .finished: "Close"
        }
    }

    private func content(_ step: Step) -> some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            if let failed {
                PitonBanner(failed, role: .danger, style: .row)
            }
            switch step {
            case .choose: choose
            case .confirmWait: EmptyView()
            case .waiting(let sessions): waiting(sessions)
            case .restarting:
                PitonSection {
                    PitonSettingRow(
                        "Restarting\u{2026}",
                        trailing: .control(PitonSpinner(.inline, tone: .accent, label: "Restarting")))
                }
            case .finished(let outcome): result(outcome)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var choose: some View {
        switch listing {
        case nil:
            if failed == nil { PitonSpinner(.header, tone: .accent, label: "Loading") }
        case .fnoxOff?:
            PitonSection {
                PitonSettingRow(Self.nothing)
            }
        case .ready(let secrets, let sessions)?:
            PitonSection(footer: Self.footer(restarting: sessions)) {
                PitonSettingRow("All Secrets", trailing: .control(toggle("All Secrets", isOn: $all)))
                ForEach(secrets) { secret in
                    PitonSettingRow(
                        secret.secret, description: used(secret, sessions),
                        trailing: .control(toggle(secret.secret, isOn: chosenBinding(secret.secret)).disabled(all)))
                }
            }
        }
    }

    private func waiting(_ sessions: [CredentialSession]) -> some View {
        PitonSection(
            "Waiting for these sessions to be idle",
            footer: "They restart together once every one is idle. Cancel the refresh to leave them as they are."
        ) {
            ForEach(sessions) { session in
                PitonSettingRow(session.title ?? "Session \(session.session)", value: describe(session.status))
            }
        }
    }

    private func result(_ outcome: CredentialOutcome) -> some View {
        PitonSection {
            PitonSettingRow(Self.summary(outcome))
            ForEach(outcome.failed, id: \.session) { failed in
                PitonSettingRow("Session \(failed.session)", notes: [.warning(failed.message)])
            }
        }
    }

    static let nothing =
        "No session runs behind fnox's credential proxy, and Piton keeps no token, so there's nothing to refresh."

    /// What a refresh does, with the `sessions` behind fnox's proxy: also one whose rules name no secret is there.
    static func footer(restarting sessions: [CredentialSession]) -> String {
        switch sessions.isEmpty {
        case true:
            "Piton reads its own tracker and forge tokens again when it next needs them. No session runs behind "
                + "fnox's proxy, so none restarts."
        case false:
            "Clears them from fnox's cache, then restarts the sessions that use them so they read the new values. "
                + "Conversations are kept. Piton reads its own tracker and forge tokens again too."
        }
    }

    static func summary(_ outcome: CredentialOutcome) -> String {
        switch (outcome.restarted.count, outcome.failed.isEmpty) {
        case (0, true): "Piton reads its tokens again when it next needs them"
        case (1, _): "1 session restarted"
        case (let count, _): "\(count) sessions restarted"
        }
    }

    static func canRefresh(_ listing: CredentialListing?, all: Bool, chosen: Set<String>) -> Bool {
        switch listing {
        case .ready?: all || !chosen.isEmpty
        case .fnoxOff?, nil: false
        }
    }

    private func toggle(_ title: String, isOn: Binding<Bool>) -> some View {
        Toggle(title, isOn: isOn)
            .toggleStyle(PitonToggle())
            .labelsHidden()
    }

    private var canRefresh: Bool { Self.canRefresh(listing, all: all, chosen: chosen) }

    private var secrets: CredentialSecrets { all ? .all : .named(chosen.sorted()) }

    private func chosenBinding(_ secret: String) -> Binding<Bool> {
        Binding(
            get: { all || chosen.contains(secret) },
            set: { on in
                if on { chosen.insert(secret) } else { chosen.remove(secret) }
            })
    }

    private func used(_ secret: CredentialInUse, _ sessions: [CredentialSession]) -> String {
        let titles = secret.sessions.compactMap { key in sessions.first { $0.session == key }?.title }
        let count = secret.sessions.count == 1 ? "1 session" : "\(secret.sessions.count) sessions"
        return titles.isEmpty ? "Used by \(count)" : "Used by \(count): \(titles.joined(separator: ", "))"
    }

    private func names(_ sessions: [CredentialSession]) -> String {
        sessions.map { $0.title.map { "“\($0)”" } ?? "Session \($0.session)" }.joined(separator: ", ")
    }

    private func describe(_ status: SessionStatus) -> String {
        switch status {
        case .idle: "idle"
        case .working: "working"
        case .needsInput: "waiting for an answer"
        case .stopping: "stopping"
        }
    }

    private func load() async {
        do {
            listing = try await store.credentials()
            failed = nil
        } catch {
            failed = String(describing: error)
        }
    }

    private func refresh(wait: Bool) async {
        sending = true
        defer { sending = false }
        do {
            switch try await store.refreshCredentials(secrets, wait: wait) {
            case .busy(let sessions): busy = sessions
            // The host's state shows the wait from here.
            case .waiting:
                busy = nil
                failed = nil
            case .done(let outcome):
                busy = nil
                finished = outcome
            }
        } catch {
            failed = String(describing: error)
        }
    }

    private func cancelRefresh() async {
        do {
            try await store.cancelCredentialRefresh()
        } catch {
            failed = String(describing: error)
        }
    }
}
