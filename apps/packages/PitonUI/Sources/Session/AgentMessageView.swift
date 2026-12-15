import PitonKit
import SwiftUI

/// Messages from other agents, or Piton's notices about a child, delivered together: each one a card with its sender and
/// what it is (a question, an answer, a notice), never drawn as the user's. The sender's name opens its session or chat.
struct AgentMessageView: View {
    let item: AgentMessageItem
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            ForEach(item.messages) { message in
                AgentMessageCard(message: message)
            }
        }
    }
}

/// Other agents' messages waiting for the agent, at the end of the conversation, read-only: "From agents · N", then
/// each one's sender and first line. A held one (the loop limit) says it waits for the user.
struct WaitingMessagesView: View {
    let messages: [WaitingMessage]
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(spacing: theme.space.s) {
            SectionLabel("From agents · \(messages.count)", color: theme.dim)
            Rectangle().fill(theme.hairline).frame(height: theme.borderWidth)
        }
        ForEach(messages) { message in
            HStack(spacing: theme.space.s) {
                SectionLabel(message.from)
                Text(message.preview)
                    .font(typography.content(.callout))
                    .foregroundStyle(theme.dim)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: theme.space.s)
                switch message.state {
                case .held: PitonBadge("waits for you", role: .warning)
                case .sending: PitonBadge("arriving")
                case .waiting: EmptyView()
                }
            }
            .accessibilityElement(children: .combine)
        }
    }
}

private struct AgentMessageCard: View {
    let message: AgentMessage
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
                .help("Open \(message.from.name)")
        } else {
            SectionLabel(message.from.name)
        }
    }

    private var open: (() -> Void)? {
        if let chat = message.from.chat { return { actions.select(chat: chat) } }
        if let session = message.from.session { return { actions.select(session) } }
        return nil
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
        case .message, .reply: .quiet
        case .notice: .info
        }
    }

    private var symbol: String {
        switch message.kind {
        case .message, .question, .reply: "bubble.left.and.text.bubble.right"
        case .notice: "bell"
        }
    }
}
