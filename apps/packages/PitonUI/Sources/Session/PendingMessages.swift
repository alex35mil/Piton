import PitonKit
import SwiftUI

/// Where a pending message stands, as its card's header shows it, and its menu: what the prompt box's tray offered.
/// Drawn by the card it lands as (`TailRows`): a user message's while the agent is idle, a queued one's while it works.
@MainActor
struct PendingStatus {
    /// What its header says after its time.
    enum Shown {
        /// On its way: to the daemon while the link is up (or a send of it went out), or into the conversation.
        case sending
        /// Waiting for the link: it goes when it's back.
        case notSent
        /// The daemon or pi refused it: the reason shows under its text.
        case refused(String)
    }

    let shown: Shown
    /// Its menu, each entry closing the menu as it runs; none while it lands.
    let entries: [MenuEntry]
    /// Its menu button's tooltip.
    let help: String

    var hasMenu: Bool { !entries.isEmpty }

    /// Its entries as the window's menu runs them: each closes the menu first.
    func closing(_ actions: ActionHandler) -> [MenuEntry] {
        entries.map { entry in
            MenuEntry(
                id: entry.id, title: entry.title, subtitle: entry.subtitle, systemImage: entry.systemImage,
                role: entry.role
            ) {
                actions.menu = nil
                entry.run()
            }
        }
    }

    /// The reason a refused message shows under its text.
    var refusal: String? {
        switch shown {
        case .refused(let reason): reason
        case .sending, .notSent: nil
        }
    }

    /// `message`'s status. `connected`: the link is up. `retry`, `edit` (nil while the box holds something it would
    /// replace), and `delete` are its actions, each run after the menu closed.
    static func of(
        _ pending: PendingMessage, connected: Bool, retry: @escaping () -> Void, edit: (() -> Void)?,
        delete: @escaping () -> Void
    ) -> PendingStatus {
        let message = pending.message
        switch pending.stage {
        case .landing:
            return PendingStatus(shown: .sending, entries: [], help: "")
        case .unsent:
            break
        }
        let shown: Shown =
            switch message.state {
            case .failed(let reason): .refused(reason)
            // A send that went out may be with pi already: it isn't "not sent", whatever the link says now.
            case .sending: connected || message.written ? .sending : .notSent
            }
        guard message.withdrawable else {
            // Its send went out and the reply was lost: it may be with pi, and goes again (once) after reconnecting.
            return PendingStatus(
                shown: shown,
                entries: [
                    MenuEntry(
                        id: "sent", title: "May have reached the agent", subtitle: "Sent again after reconnecting",
                        systemImage: "arrow.triangle.2.circlepath"
                    ) {}
                ], help: "It may have reached the agent: it's sent again after reconnecting")
        }
        var entries: [MenuEntry] = []
        switch message.state {
        case .failed: entries.append(MenuEntry(id: "retry", title: "Retry", systemImage: "arrow.clockwise", run: retry))
        case .sending: break
        }
        if let edit {
            entries.append(MenuEntry(id: "edit", title: "Edit", systemImage: "pencil", run: edit))
        }
        entries.append(MenuEntry(id: "delete", title: "Delete", systemImage: "trash", role: .danger, run: delete))
        return PendingStatus(shown: shown, entries: entries, help: "Edit or delete")
    }
}

extension PendingMessage {
    /// Its images, from its box's draft (fetched from this device while they wait to upload).
    var imageSources: [ImageSource] {
        guard let draft = message.draft else { return [] }
        return message.images.map { .draft(key: draft, image: $0) }
    }

    /// The lane it lands in when it's queued: pi queues a plain send as a follow-up.
    var lane: Delivery {
        switch message.mode {
        case .steer: .steer
        case .prompt, .followUp: .followUp
        }
    }
}
