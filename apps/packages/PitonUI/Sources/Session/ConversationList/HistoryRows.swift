import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// The conversation's other entries as rows: summaries, a chat's rotation dividers and carry-overs, and messages
/// from other agents.
extension RowBuilder {
    /// A summary: a fold with its title and tokens; open, its text.
    func summaryCard(_ summary: SummaryItem, row: RowID) -> RowNode {
        let key = "summary"
        let open = context.isExpanded(key)
        let title: String =
            switch summary.kind {
            case .compaction: "Compacted"
            case .branch: "Branch summary"
            }
        var header: [LineItem] = [
            .chevron(.disclosure, expanded: open, size: style.typography.points(.label) * 0.9),
            .label(style.sectionLabel(title)),
        ]
        if case .compaction(let tokens?) = summary.kind {
            let text: String =
                switch tokens.after {
                case let after?: "\(TokenCount.text(tokens.before)) → \(TokenCount.text(after)) tokens"
                case nil: "from \(TokenCount.text(tokens.before)) tokens"
                }
            header.append(.label(style.line(text, font: style.label, color: style.dim)))
        }
        let spacing: CGFloat = 8
        let fold = RowNode.line(
            "summary.header", header,
            tap: .header(padding: style.space.m, below: open ? spacing : style.space.m) { [context] in
                context.toggle(key, row: row)
            })
        let body: RowNode? =
            open
            ? .text(
                "summary.text",
                .plain(
                    PlainText(text: style.line(summary.text, font: style.callout, color: style.secondary), wraps: true))
            )
            : nil
        return .card(
            "summary", CardLook(fill: style.raised.withAlphaComponent(0.6), border: nil), padding: style.space.m,
            .column([fold, body], spacing: spacing))
    }

    /// Where a chat went on in a new session: the day and time between hairlines, why in a word, a sentence on hover.
    func rotationDivider(_ rotation: RotationItem) -> RowNode {
        let started = Date(timeIntervalSince1970: TimeInterval(rotation.startedAt) / 1000)
        var items: [LineItem] = [.label(style.sectionLabel(Self.when(started), color: style.secondary))]
        let why: String? =
            switch rotation.reason {
            case .clear?: "cleared"
            case .tokenBudget?: "long conversation"
            case .idleGap?: "after a pause"
            case .pi?: "new conversation"
            case nil: nil
            }
        if let why {
            let color = rotation.reason == .clear ? style.accent : style.dim
            items.append(.label(style.line(why, font: style.caption, color: color)))
        }
        return .inset(
            .rule("rotation", color: style.hairline, center: items, tooltip: Self.sentence(rotation)),
            top: style.space.m, bottom: style.space.m)
    }

    /// The day and time a chat's new session started: "Mon 14 Dec · 13:05".
    private static func when(_ date: Date) -> String {
        "\(date.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))) \u{00b7} "
            + date.formatted(date: .omitted, time: .shortened)
    }

    /// Why the conversation went on in a new session, in a sentence: the divider's tooltip.
    private static func sentence(_ rotation: RotationItem) -> String {
        let at = when(Date(timeIntervalSince1970: TimeInterval(rotation.startedAt) / 1000))
        switch rotation.reason {
        case .clear?:
            return "You cleared the context at \(at). The agent started fresh with the last exchanges carried over."
        case .tokenBudget?:
            return
                "The conversation reached its size budget, so the agent started fresh at \(at), with the last exchanges carried over."
        case .idleGap?:
            return "After a pause, the agent started fresh at \(at), with the last exchanges carried over."
        case .pi?: return "The agent started a new conversation at \(at)."
        case nil: return "A new conversation started at \(at)."
        }
    }

    /// A carry-over's fold line: "Carried over: 2 exchanges from Fri 11 Dec".
    private static func carriedTitle(_ carried: CarryOverItem) -> String {
        let count = carried.exchanges.count
        let what = count == 1 ? "1 exchange" : "\(count) exchanges"
        guard let ended = carried.ended else { return "Carried over: \(what)" }
        let date = Date(timeIntervalSince1970: TimeInterval(ended) / 1000)
        return "Carried over: \(what) from \(when(date))"
    }

    /// What a chat's new session carried over: a fold; open, each exchange with a hairline at its side.
    func carryOver(_ carried: CarryOverItem, row: RowID) -> RowNode {
        let key = "carried"
        let open = context.isExpanded(key)
        let fold = RowNode.line(
            "carried.header",
            [
                .chevron(.disclosure, expanded: open, size: style.typography.points(.label) * 0.9),
                .label(style.sectionLabel(Self.carriedTitle(carried))),
            ],
            tap: .header(padding: style.space.m, below: open ? style.space.s : style.space.m) { [context] in
                context.toggle(key, row: row)
            })
        var parts: [RowNode] = [fold]
        if open {
            for (index, exchange) in carried.exchanges.enumerated() {
                let line: (String, String) -> RowNode = { who, text in
                    .stack(
                        [
                            .line("carried.\(index).\(who)", [.label(style.sectionLabel(who))]),
                            .text(
                                "carried.\(index).\(who).text",
                                .plain(
                                    PlainText(
                                        text: style.line(text, font: style.callout, color: style.secondary), wraps: true
                                    ))),
                        ], spacing: 2)
                }
                parts.append(
                    .bar(
                        "carried.\(index)", color: style.hairline, inset: style.space.s,
                        .column(
                            [
                                exchange.user.isEmpty ? nil : line("You", exchange.user),
                                exchange.assistant.isEmpty ? nil : line("Agent", exchange.assistant),
                            ], spacing: style.space.xs)))
            }
        }
        return .card(
            "carried", CardLook(fill: style.raised.withAlphaComponent(0.6), border: nil), padding: style.space.m,
            .stack(parts, spacing: style.space.s))
    }

    /// Messages from other agents: each a card with its sender (a link to its chat or session), kind, state, and time.
    func agentMessages(_ messages: [(AgentMessage, WaitingMessageState?)], fallback: Int64?, key: String)
        -> RowNode
    {
        .stack(
            messages.map { message, state in
                let id = "\(key).\(message.id)"
                let symbol: String =
                    switch message.kind {
                    case .message, .question, .reply: "bubble.left.and.text.bubble.right"
                    case .notice: "bell"
                    }
                let kind: String =
                    switch message.kind {
                    case .message: "message"
                    case .question: "question"
                    case .reply: "answer"
                    case .notice: "notice"
                    }
                let role: Role =
                    switch message.kind {
                    case .question: .accent
                    case .message, .reply, .notice: .quiet
                    }
                var line: [LineItem] = [.symbol(symbol, size: style.typography.points(.label), color: style.dim)]
                let actions = context.actions
                if let chat = message.from.chat {
                    line.append(
                        .link(
                            style.sectionLabel(message.from.name, color: style.accent),
                            tooltip: "Open \(message.from.name)"
                        ) {
                            actions?.show(.chat(chat))
                        })
                } else if let session = message.from.session {
                    line.append(
                        .link(
                            style.sectionLabel(message.from.name, color: style.accent),
                            tooltip: "Open \(message.from.name)"
                        ) {
                            if let actions { actions.show(actions.screen(of: session)) }
                        })
                } else {
                    line.append(.label(style.sectionLabel(message.from.name), truncates: true))
                }
                line.append(.badge(kind, role: role))
                switch state {
                case .held?: line.append(.badge("waits for you", role: .warning))
                case .waiting?: line.append(.badge("waiting", role: .quiet))
                case .sending?: line.append(.badge("arriving", role: .quiet))
                case nil: break
                }
                line.append(.spacer(min: style.space.s))
                if let ms = message.sentAt.map(Int64.init) ?? fallback {
                    let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
                    let label = { style.line($0, font: style.caption, color: style.dim) }
                    if Calendar.current.isDateInToday(date) {
                        line.append(.label(label(date.formatted(date: .omitted, time: .shortened))))
                    } else {
                        // On a narrow card the day alone: the time would take the sender's name's room.
                        let day = Date.FormatStyle.dateTime.month(.abbreviated).day()
                        line.append(
                            .label(label(date.formatted(day.hour().minute())), short: label(date.formatted(day))))
                    }
                }
                return RowNode.card(
                    id, CardLook(fill: style.raised.withAlphaComponent(0.6), border: nil), padding: style.space.m,
                    .stack(
                        [
                            .line("\(id).header", line),
                            .text(
                                "\(id).text",
                                .plain(
                                    PlainText(
                                        text: style.line(message.text, font: style.callout, color: style.secondary),
                                        wraps: true))),
                        ], spacing: style.space.xs))
            }, spacing: style.space.s)
    }
}
