import PitonKit
import SwiftUI

/// The messages waiting for the agent, at the end of the conversation, drawn as pending: a "Queued · N" divider ("Paused ·
/// N" after an abort), then each message with a dashed outline, no fill, and dimmed text, its lane badge the only color.
/// Each has its actions in a menu (Edit, Send Now while the agent is idle, Switch, Remove); the one open in the prompt box
/// shows `bubble.and.pencil` in the menu's place. After them, the messages the user sent while the agent worked that the
/// queue doesn't show yet (`PendingMessage`): the cards they'll be, with a spinner while they go.
struct QueuedMessagesView: View {
    let queue: Queue
    /// Each message's text as Markdown (`SessionModel.queuedMarkdown`).
    let markdown: [QueuedMessageID: MarkdownDocument]
    /// The messages on their way into the queue, with their status and menu.
    let pending: [(message: PendingMessage, status: PendingStatus)]
    let session: SessionKey
    let images: ImageLibrary
    let highlighter: CodeHighlighter
    /// Runs a change; its outcome (a refusal) is the caller's to show.
    let change: (QueueChange) -> Void
    /// Opens a message in the prompt box.
    let edit: (QueuedMessage) -> Void
    @Environment(\.theme) private var theme

    /// After an abort, what waits is kept until the user sends it.
    private var paused: Bool { queue.messages.contains { $0.state == .paused } }

    var body: some View {
        let count = queue.messages.count + pending.count
        QueueDivider(text: "\(paused ? "Paused" : "Queued") · \(count)", paused: paused)
        ForEach(queue.messages) { message in
            QueuedMessageView(
                message: message, markdown: markdown[message.id], session: session, images: images,
                highlighter: highlighter, change: change, edit: edit)
        }
        ForEach(pending, id: \.message.id) { pending in
            QueuedCard(
                lane: pending.message.lane, markdown: pending.message.markdown, images: pending.message.imageSources,
                library: images, highlighter: highlighter, refusal: pending.status.refusal,
                menu: pending.status.closing(actions)
            ) {
                PendingLabel(status: pending.status)
            } trailing: {
                if pending.status.hasMenu { pending.status.menuButton }
            }
        }
    }

    @Environment(ActionHandler.self) private var actions
}

/// "Queued · 2" and a rule to the column's edge.
private struct QueueDivider: View {
    let text: String
    let paused: Bool
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.s) {
            SectionLabel(text, color: paused ? theme.color("queued.paused.color") : theme.dim)
            Rectangle().fill(theme.hairline).frame(height: theme.borderWidth)
        }
    }
}

/// A message waiting for the agent, as its card draws it: its lane, where it stands, its menu, its text dimmed, and its
/// images, in a dashed outline with no fill. A queued message and one on its way into the queue are the same card.
private struct QueuedCard<Status: View, Trailing: View>: View {
    let lane: Delivery
    let markdown: MarkdownDocument?
    let images: [ImageSource]
    let library: ImageLibrary
    let highlighter: CodeHighlighter
    /// Why the host refused it, under its text.
    var refusal: String?
    /// Its right-click menu (the Mac's).
    let menu: [MenuEntry]
    @ViewBuilder let status: Status
    @ViewBuilder let trailing: Trailing
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: theme.space.s) {
                switch lane {
                case .steer: PitonBadge("Steer", role: .accent)
                case .followUp: PitonBadge("Follow-up", role: .info)
                }
                status
                Spacer(minLength: theme.space.s)
                trailing
            }
            if let markdown {
                // Its Markdown as a sent message shows it, dimmed while it waits.
                PitonMarkdown(document: markdown, highlighter: highlighter, tone: .pending)
            }
            if let refusal {
                Text(refusal).font(theme.typography.content(.footnote)).foregroundStyle(theme.danger.fg)
            }
            if !images.isEmpty {
                ImageStrip(images: images, library: library)
            }
        }
        .padding(theme.space.m)
        .frame(maxWidth: .infinity, alignment: .leading)
        // Pending, not sent: no fill, a dashed outline.
        .overlay {
            let dash = theme.length("queued.border.dash")
            PitonShape(.l, in: theme)
                .inset(by: theme.borderWidth / 2)
                .stroke(
                    theme.color("queued.border.color"),
                    style: StrokeStyle(lineWidth: theme.borderWidth, dash: [dash, dash]))
        }
        .pitonContextMenu(menu)
    }
}

private struct QueuedMessageView: View {
    let message: QueuedMessage
    let markdown: MarkdownDocument?
    let session: SessionKey
    let images: ImageLibrary
    let highlighter: CodeHighlighter
    let change: (QueueChange) -> Void
    let edit: (QueuedMessage) -> Void
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        QueuedCard(
            lane: message.lane, markdown: markdown,
            images: message.images.map { .session(session, $0.image) }, library: images,
            highlighter: highlighter, menu: message.changeable ? menuEntries : []
        ) {
            Text(status).font(theme.typography.data(.label)).foregroundStyle(theme.dim).lineLimit(1)
        } trailing: {
            trailing
        }
        .opacity(message.state == .sending ? 0.6 : 1)
    }

    /// The menu's button, or, while the message is open in the prompt box, a plain indicator in its place.
    @ViewBuilder private var trailing: some View {
        switch message.state {
        case .editing:
            Image(systemName: "bubble.and.pencil")
                .foregroundStyle(theme.dim)
                .pitonTooltip("Being edited in the prompt box")
                .accessibilityLabel("Being edited")
        case .waiting, .paused:
            // Its hit room reaches into the card's padding: the symbol sits at the padding's edge, as the badge does.
            Button("Actions", systemImage: "ellipsis") { openMenu() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .fixedSize()
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: {
                    frame = $0
                }
                .glyphEdge([.trailing, .vertical])
        case .sending:
            EmptyView()
        }
    }

    private var status: String {
        switch message.state {
        case .waiting: message.lane == .steer ? "next turn" : "after this run"
        case .paused: "paused"
        case .editing: message.lane == .steer ? "next turn" : "after this run"
        case .sending: "sending"
        }
    }

    private var entries: [MenuEntry] {
        let other = message.lane == .steer ? "Switch to Follow-up" : "Switch to Steer"
        var entries = [MenuEntry(id: "edit", title: "Edit", systemImage: "pencil") { edit(message) }]
        // Only while the agent is idle (the core says): during a run it would go no sooner than its turn.
        if message.sendable {
            entries.append(
                MenuEntry(id: "send", title: "Send Now", systemImage: "arrow.up") { change(.sendNow(message.id)) })
        }
        entries.append(
            MenuEntry(id: "switch", title: other, systemImage: "arrow.left.arrow.right") {
                change(.switchLane(message.id))
            })
        entries.append(
            MenuEntry(id: "remove", title: "Remove", systemImage: "trash", role: .danger) {
                change(.remove(message.id))
            })
        return entries
    }

    /// The entries as the window's menu runs them: each closes the menu first.
    private var menuEntries: [MenuEntry] {
        entries.map { entry in
            MenuEntry(id: entry.id, title: entry.title, systemImage: entry.systemImage, role: entry.role) {
                actions.menu = nil
                entry.run()
            }
        }
    }

    private func openMenu() {
        let list = PitonMenuList(entries: menuEntries, width: .actions, close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: frame, side: .below, content: AnyView(list))
    }
}
