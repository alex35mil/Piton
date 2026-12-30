import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// What follows the entries as a row: pending messages, the queue, waiting messages, and the run and compaction
/// lines.
extension RowBuilder {
    func tail(_ tail: TailContent, row: RowID) -> RowNode {
        var parts: [RowNode] = []
        // What the user sent that lands in the conversation (the agent was idle): the card it lands as, pending.
        for pending in tail.pending where pending.message.place == .conversation {
            parts.append(pendingUser(pending, row: row))
        }
        let queued = tail.pending.filter { $0.message.place == .queue }
        if !tail.queue.isEmpty || !queued.isEmpty {
            parts.append(queue(tail.queue, markdown: tail.queueMarkdown, pending: queued, row: row))
        }
        if !tail.waiting.isEmpty {
            parts.append(agentMessages(tail.waiting.map { ($0.message, $0.state) }, fallback: nil, key: "waiting"))
        }
        if let compaction = tail.compaction {
            let reason: String =
                switch compaction.reason {
                case .manual: "manual"
                case .threshold: "context near its limit"
                case .overflow: "context overflow"
                }
            parts.append(
                .line(
                    "compaction",
                    [
                        .spinner(side: style.typography.points(.label)),
                        .label(style.line("Compacting…", font: style.caption, color: style.secondary)),
                        .label(style.line(reason, font: style.caption, color: style.dim), truncates: true),
                    ]))
        } else if let run = tail.run {
            parts.append(.line("run", runItems(run)))
        }
        return .stack(parts, spacing: style.spacing)
    }

    /// The active run: its verb beside a spinner, or, while the agent waits for a steer's edit, that it's paused and why.
    private func runItems(_ run: ActiveRun) -> [LineItem] {
        let working: [LineItem] = [
            .spinner(side: style.typography.points(.label)),
            .label(style.line("\(run.verb)…", font: style.caption, color: style.secondary), truncates: true),
        ]
        switch run.doing {
        case .pausedForEdit:
            return [
                .symbol("pause.circle", size: style.typography.points(.label), color: style.queuedPaused),
                .label(
                    style.line("Paused while a queued steer is edited", font: style.caption, color: style.queuedPaused),
                    truncates: true),
            ]
        case .thinking:
            return working + [.label(style.line("· thinking", font: style.caption, color: style.dim))]
        case .writing, .tool, nil:
            return working
        }
    }

    /// A pending message's menu entries, each closing the window's menu as it runs. Worked out as the menu opens, not as
    /// the row was made: Edit is offered only while the prompt box holds nothing it would replace, which the box decides
    /// now.
    private func pendingMenu(_ pending: PendingMessage) -> @MainActor () -> [MenuEntry] {
        let context = context
        return {
            guard let actions = context.actions, let status = context.queue?.pending(pending) else { return [] }
            return status.closing(actions)
        }
    }

    private func pendingUser(_ pending: PendingMessage, row: RowID) -> RowNode {
        let status = context.queue?.pending(pending)
        var header: [LineItem] = [.label(style.sectionLabel("You", color: style.dim))]
        if let time = time(pending.message.at) { header.append(time) }
        if let status { header += pendingLabel(status) }
        header.append(.spacer(min: style.space.s))
        var menu: (@MainActor () -> [MenuEntry])?
        if let status, status.hasMenu {
            let entries = pendingMenu(pending)
            header.append(.menu(help: status.help, entries: entries))
            menu = entries
        }
        return userCard(
            header: header, message: pending.message.text.plain, markdown: pending.markdown, tone: .pending,
            refusal: status?.refusal,
            images: pending.imageSources, row: row, accent: style.dim, fill: 0.03, menu: menu,
            key: "pending.\(pending.id)")
    }

    private func pendingLabel(_ status: PendingStatus) -> [LineItem] {
        switch status.shown {
        case .sending: [.spinner(side: style.typography.points(.label))]
        case .notSent: [.label(style.line("Not sent", font: style.label, color: style.dim))]
        case .refused: [.label(style.line("Refused", font: style.label, color: style.color(.danger)))]
        }
    }

    /// The queue: "Queued · N" (or "Paused") and a rule, then each message's card, then those on their way into it.
    private func queue(
        _ messages: [QueuedMessage], markdown: [QueuedMessageID: MarkdownDocument], pending: [PendingMessage],
        row: RowID
    ) -> RowNode {
        let paused = messages.contains { $0.state == .paused }
        let color = paused ? style.queuedPaused : style.dim
        var parts: [RowNode] = [
            .line(
                "queue.divider",
                [
                    .label(
                        style.sectionLabel(
                            "\(paused ? "Paused" : "Queued") · \(messages.count + pending.count)", color: color)),
                    .hairline(style.hairline),
                ])
        ]
        for message in messages {
            parts.append(queuedCard(message, markdown: markdown[message.id], row: row))
        }
        for pending in pending {
            let status = context.queue?.pending(pending)
            var header: [LineItem] = [lane(pending.lane)]
            if let status { header += pendingLabel(status) }
            header.append(.spacer(min: style.space.s))
            var menu: (@MainActor () -> [MenuEntry])?
            if let status, status.hasMenu {
                let entries = pendingMenu(pending)
                header.append(.menu(help: status.help, entries: entries))
                menu = entries
            }
            parts.append(
                queuedShape(
                    "queued.pending.\(pending.id)", header: header, message: pending.message.text.plain,
                    markdown: pending.markdown,
                    refusal: status?.refusal,
                    images: pending.imageSources, row: row, menu: menu, opacity: 1))
        }
        return .stack(parts, spacing: style.spacing)
    }

    private func lane(_ lane: Delivery) -> LineItem {
        switch lane {
        case .steer: .badge("Steer", role: .accent)
        case .followUp: .badge("Follow-up", role: .info)
        }
    }

    private func queuedCard(_ message: QueuedMessage, markdown: MarkdownDocument?, row: RowID) -> RowNode {
        let status: String =
            switch message.state {
            case .waiting, .editing: message.lane == .steer ? "next turn" : "after this run"
            case .paused: "paused"
            case .sending: "sending"
            }
        var header: [LineItem] = [lane(message.lane), .label(style.line(status, font: style.label, color: style.dim))]
        header.append(.spacer(min: style.space.s))
        let entries: @MainActor () -> [MenuEntry] = { [context] in Self.queueEntries(message, context: context) }
        switch message.state {
        case .editing:
            header.append(
                .marked(
                    "bubble.and.pencil", size: style.glyphSymbol, color: style.dim,
                    tooltip: "Being edited in the prompt box"))
        case .waiting, .paused:
            header.append(.menu(help: "Actions", entries: entries))
        case .sending:
            break
        }
        return queuedShape(
            "queued.\(message.id)", header: header, message: message.text, markdown: markdown, refusal: nil,
            images: message.images.map { .session(context.session, $0.image) }, row: row,
            menu: message.changeable ? entries : nil, opacity: message.state == .sending ? 0.6 : 1)
    }

    /// A queued message's menu, each entry closing the window's menu as it runs.
    private static func queueEntries(_ message: QueuedMessage, context: RowContext) -> [MenuEntry] {
        guard let queue = context.queue, let actions = context.actions else { return [] }
        let other = message.lane == .steer ? "Switch to Follow-up" : "Switch to Steer"
        var entries = [MenuEntry(id: "edit", title: "Edit", systemImage: "pencil") { queue.open(message) }]
        if message.sendable {
            entries.append(
                MenuEntry(id: "send", title: "Send Now", systemImage: "arrow.up") { queue.change(.sendNow(message.id)) }
            )
        }
        entries.append(
            MenuEntry(id: "switch", title: other, systemImage: "arrow.left.arrow.right") {
                queue.change(.switchLane(message.id))
            })
        entries.append(
            MenuEntry(id: "remove", title: "Remove", systemImage: "trash", role: .danger) {
                queue.change(.remove(message.id))
            })
        return entries.map { entry in
            MenuEntry(id: entry.id, title: entry.title, systemImage: entry.systemImage, role: entry.role) {
                actions.menu = nil
                entry.run()
            }
        }
    }

    /// A message waiting for the agent: its lane and status, its menu, its text dimmed, its images, in a dashed outline.
    private func queuedShape(
        _ id: String, header: [LineItem], message: String, markdown: MarkdownDocument?, refusal: String?,
        images: [ImageSource],
        row: RowID, menu: (@MainActor () -> [MenuEntry])?, opacity: CGFloat
    ) -> RowNode {
        let content = RowNode.column(
            [
                .line("\(id).header", header),
                markdown.map {
                    userText(
                        "\(id).text", message, $0, tone: .pending, row: row, last: refusal == nil && images.isEmpty)
                },
                refusal.map {
                    .text(
                        "\(id).refusal",
                        .plain(
                            PlainText(
                                text: style.line($0, font: style.footnote, color: style.color(.danger)), wraps: true)))
                },
                images.isEmpty ? nil : .images("\(id).images", images),
            ], spacing: 6)
        let look = CardLook(fill: nil, border: style.queuedBorder, dashed: true, menu: menu, opacity: opacity)
        return userSide(.card(id, look, padding: style.space.m, content))
    }
}
