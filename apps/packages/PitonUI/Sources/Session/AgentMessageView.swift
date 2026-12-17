import PitonKit
import SwiftUI

/// Messages from other agents, and the daemon's notices about a child, delivered together: each one a card with its
/// sender, what it is (a message, a question, an answer, a notice), and when it was sent, never drawn as the user's.
/// The sender's name opens its session or chat; a notice's sender is the child it's about.
struct AgentMessageView: View {
    let item: AgentMessageItem

    var body: some View {
        AgentMessageCards(messages: item.messages.map { ($0, nil) }, fallback: item.timestamp)
    }
}

/// The messages waiting for the agent, at the end of the conversation: each one the card it will be once delivered,
/// where the batch lands, with where it is (arriving, or waiting for the user past the loop limit). On delivery the
/// delivered item takes its place, in the same look.
struct WaitingMessagesView: View {
    let messages: [WaitingMessage]

    var body: some View {
        AgentMessageCards(messages: messages.map { ($0.message, $0.state) }, fallback: nil)
    }
}

/// Agent message cards, stacked; each with its delivery state while it waits.
private struct AgentMessageCards: View {
    let messages: [(AgentMessage, WaitingMessageState?)]
    /// The time for a message that doesn't carry its own: its batch's.
    let fallback: Int64?
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            ForEach(messages, id: \.0.id) { message, state in
                AgentMessageCard(message: message, state: state, fallback: fallback)
            }
        }
    }
}

private struct AgentMessageCard: View {
    let message: AgentMessage
    let state: WaitingMessageState?
    let fallback: Int64?
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            HStack(spacing: theme.space.s) {
                Image(systemName: symbol)
                    .font(.system(size: typography.points(.label)))
                    .foregroundStyle(theme.dim)
                sender
                PitonBadge(kind, role: role)
                switch state {
                case .held?: PitonBadge("waits for you", role: .warning)
                case .waiting?, .sending?: PitonBadge("arriving")
                case nil: EmptyView()
                }
                Spacer(minLength: theme.space.s)
                if let time {
                    Text(time)
                        .font(typography.data(.caption))
                        .foregroundStyle(theme.dim)
                        .lineLimit(1)
                }
            }
            Text(message.text)
                .font(typography.content(.callout))
                .foregroundStyle(theme.secondary)
                .textSelection(.enabled)
        }
        .pitonCard(fill: theme.raised.opacity(0.6))
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(kind) from \(message.from.name): \(message.text)")
    }

    /// The sender's name: a link to its chat or session when it has one.
    @ViewBuilder private var sender: some View {
        if let open {
            Button(action: open) { SectionLabel(message.from.name, color: theme.accent.fg) }
                .buttonStyle(.plain)
                .pitonTooltip("Open \(message.from.name)", tap: .containerTaps)
        } else {
            SectionLabel(message.from.name)
        }
    }

    private var open: (() -> Void)? {
        if let chat = message.from.chat { return { actions.select(chat: chat) } }
        if let session = message.from.session { return { actions.select(session) } }
        return nil
    }

    /// When it was sent: a time today, with the day otherwise.
    private var time: String? {
        guard let ms = message.sentAt.map(Int64.init) ?? fallback else { return nil }
        let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        return Calendar.current.isDateInToday(date)
            ? date.formatted(date: .omitted, time: .shortened)
            : date.formatted(.dateTime.month(.abbreviated).day().hour().minute())
    }

    private var kind: String {
        switch message.kind {
        case .message: "message"
        case .question: "question"
        case .reply: "answer"
        case .notice: "notice"
        }
    }

    private var role: Role {
        switch message.kind {
        case .question: .accent
        case .message, .reply, .notice: .quiet
        }
    }

    private var symbol: String {
        switch message.kind {
        case .message, .question, .reply: "bubble.left.and.text.bubble.right"
        case .notice: "bell"
        }
    }
}
