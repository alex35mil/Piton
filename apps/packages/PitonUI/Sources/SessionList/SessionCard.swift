import PitonKit
import SwiftUI

/// A session in the session list, as a tile: in its normal form where it runs and its state (its work's stage, with the
/// dot and color saying whether the agent runs), its title, then its item,
/// runtime, and clients, with the draft mark and last activity on the right, and a bell on its corner while it's unread; in its compact form one line
/// (`[workspace.session_list] cards`). A flag's badge and note take the clients' place in the normal form, so the card
/// isn't taller; in the compact form the badge ends the title's line, with the note under it; a thread has both on a line
/// under its own (`FlagLine`). Where it runs is an uppercase label, like its state across from it. A thread is always
/// one line, as the chat's row it sits under: its title, then the draft and host marks, its status dot, and when it
/// last moved. Selection is the tile's leading accent bar, nothing else.
struct SessionCard: View {
    let session: SessionEntry
    let selected: Bool
    let cards: SessionCards
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.statusLabels) private var labels

    /// How it's drawn: a thread as a chat's row, any other session by the device's card setting.
    private enum Form {
        case normal, compact, thread
    }

    private var form: Form {
        switch (session.kind, cards) {
        case (.thread, _): .thread
        case (.session, .normal), (.chat, .normal): .normal
        case (.session, .compact), (.chat, .compact): .compact
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs + 2) {
            switch form {
            case .normal: normal
            case .compact: compact
            case .thread:
                thread
                if let flag = session.flag { FlagLine(flag: flag) }
            }
        }
        .padding(.vertical, padding.vertical)
        .padding(.leading, padding.leading)
        .padding(.trailing, padding.trailing)
        .pitonTile(selected ? .selected : .plain, clickable: true)
        .unreadBell(session.unread)
    }

    private var normal: some View {
        VStack(alignment: .leading, spacing: theme.space.xs + 2) {
            HStack(spacing: theme.space.s) {
                SectionLabel(session.checkout.label, color: theme.secondary)
                    .truncationMode(.middle)
                    .layoutPriority(1)
                Spacer(minLength: theme.space.s)
                StatusDot(state: session.state)
                SectionLabel(labels.word(session), color: theme.state(session.state))
                    .fixedSize(horizontal: true, vertical: false)
            }
            Text(session.displayTitle)
                .font(typography.content(.sessionCardTitle))
                .foregroundStyle(session.isStopped ? theme.secondary : theme.text)
                .lineLimit(1)
            HStack(spacing: theme.space.s + 2) {
                if let reference = session.item?.reference {
                    Text(reference).fixedSize()
                }
                RuntimeMark(runtime: session.runtime)
                if let flag = session.flag {
                    // Close to both: a separator, not an item of its own.
                    if session.item?.reference != nil {
                        Text(verbatim: "\u{00b7}").padding(.horizontal, -theme.space.xs)
                    }
                    FlagLine(flag: flag).keepsLineHeight()
                } else if let clients = session.live?.clients, clients > 0 {
                    ClientsMark(count: clients)
                }
                Spacer(minLength: session.flag == nil ? theme.space.s : 0)
                if session.draft != nil { DraftMark() }
                if let at = session.messageAt { LastMessage(at: at).fixedSize() }
            }
            .foregroundStyle(theme.dim)
            .marksKeepLineHeight()
            // After the wrapper, so its hidden line is caption-size too.
            .font(typography.data(.caption))
        }
    }

    @ViewBuilder private var compact: some View {
        HStack(spacing: theme.space.s) {
            StatusDot(state: session.state)
            Text(session.displayTitle)
                .font(typography.content(.sessionCardTitle))
                .foregroundStyle(session.isStopped ? theme.secondary : theme.text)
                .lineLimit(1)
                .frame(
                    minWidth: session.flag == nil ? nil : typography.points(.sessionCardTitle) * 4, alignment: .leading)
            Spacer(minLength: 0)
            if session.draft != nil { DraftMark().font(typography.data(.caption)) }
            if let flag = session.flag {
                FlagBadge(flag: flag, form: .short)
                    .keepsLineHeight()
                    .pitonTooltip(flag.text, tap: .containerTaps)
                    // The title gives way first, down to a few letters.
                    .layoutPriority(1)
            }
        }
        .marksKeepLineHeight()
        if let flag = session.flag, flag.summary != nil {
            FlagSummary(flag: flag).pitonTooltip(flag.text, tap: .containerTaps)
        }
    }

    /// A chat's row's layout (`ChatRow`): the title gives way first; the dot only while there's something to show
    /// (running, waiting, failed, starting), not once stopped.
    private var thread: some View {
        HStack(spacing: theme.space.s + 2) {
            Text(session.displayTitle)
                .font(typography.content(.sessionCardTitle))
                .foregroundStyle(session.isStopped ? theme.secondary : theme.text)
                .lineLimit(1)
                .truncationMode(.tail)
                .layoutPriority(1)
            Spacer(minLength: theme.space.s)
            HStack(spacing: theme.space.s + 2) {
                if session.draft != nil { DraftMark() }
                RuntimeMark(runtime: session.runtime)
                if !session.isStopped { StatusDot(state: session.state) }
                if let at = session.messageAt { LastMessage(at: at).lineLimit(1) }
            }
            .fixedSize()
            .foregroundStyle(theme.dim)
            .font(typography.data(.caption))
        }
        .marksKeepLineHeight()
    }

    private var padding: (vertical: CGFloat, leading: CGFloat, trailing: CGFloat) {
        switch form {
        case .normal: (theme.space.s + 2, theme.space.m + 2, theme.space.m)
        case .compact: (theme.space.s - 1, theme.space.m, theme.space.s + 2)
        // A project chat's row's.
        case .thread: (theme.space.s, theme.space.m + 2, theme.space.m)
        }
    }
}

/// A session not created yet, in the session list: where it'll run and its first line, as a session card draws them.
struct DraftCard: View {
    let draft: Draft
    let selected: Bool
    let cards: SessionCards
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        Group {
            switch cards {
            case .normal:
                VStack(alignment: .leading, spacing: theme.space.xs + 2) {
                    HStack(spacing: theme.space.s) {
                        SectionLabel(checkoutLabel, color: theme.secondary)
                            .truncationMode(.middle)
                        Spacer(minLength: theme.space.s)
                        SectionLabel("Draft", color: theme.secondary)
                    }
                    title
                }
                .padding(.vertical, theme.space.s + 2)
                .padding(.leading, theme.space.m + 2)
                .padding(.trailing, theme.space.m)
            case .compact:
                HStack(spacing: theme.space.s) {
                    DraftMark().font(typography.data(.caption)).foregroundStyle(theme.dim)
                    title
                    Spacer(minLength: 0)
                }
                .padding(.vertical, theme.space.s - 1)
                .padding(.leading, theme.space.m)
                .padding(.trailing, theme.space.s + 2)
            }
        }
        .pitonTile(selected ? .selected : .plain, clickable: true)
    }

    private var title: some View {
        Text(draft.text.firstLine ?? "")
            .font(typography.content(.sessionCardTitle))
            .foregroundStyle(theme.text)
            .lineLimit(1)
    }

    private var checkoutLabel: String {
        switch draft.target {
        case .newSession(let session): session.checkout.label
        case .session: ""
        }
    }
}

/// A symbol on a card's line. It takes no height of its own: some symbols are taller than the line's text in some fonts
/// (`square.and.pencil` in Berkeley Mono at 12 pt is 15 pt over the text's 14), and a mark appearing must never change
/// the card's height. The line keeps its text's height with `marksKeepLineHeight()`.
private struct CardMark: View {
    let systemName: String

    var body: some View {
        Image(systemName: systemName)
            .frame(height: 0)
    }
}

extension View {
    /// Something taller than a card's line (a badge) drawn on it without making it taller, as `CardMark` is.
    fileprivate func keepsLineHeight() -> some View {
        fixedSize(horizontal: false, vertical: true).frame(height: 0)
    }

    /// A card's line as tall as one line of its text, with or without marks (`CardMark`) or text in it: a hidden line
    /// of text under it sets the height (a background wouldn't: it never sizes its view).
    fileprivate func marksKeepLineHeight() -> some View {
        ZStack(alignment: .leading) {
            Text(verbatim: " ").hidden()
            self
        }
    }
}

/// The mark of an unsent draft in a session's prompt box: the host keeps it, so every device shows it.
private struct DraftMark: View {
    var body: some View {
        CardMark(systemName: "square.and.pencil")
            .accessibilityLabel("Unsent draft")
    }
}

/// Where the session runs, shown only outside the sandbox (the default): host, in the warning color.
private struct RuntimeMark: View {
    let runtime: SessionRuntime
    @Environment(\.theme) private var theme

    var body: some View {
        switch runtime {
        case .sandbox: EmptyView()
        case .host:
            CardMark(systemName: "exclamationmark.shield")
                .foregroundStyle(theme.warning.fg)
                .accessibilityLabel("Runs on the host")
                .help("Runs on the host, outside the sandbox")
        }
    }
}

/// The clients attached to a session: the devices symbol, then the count.
private struct ClientsMark: View {
    let count: Int
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.xs) {
            CardMark(systemName: "macbook.and.iphone")
            Text("\(count)")
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(count) clients attached")
    }
}

/// When a session's conversation last moved (its newest message), relative to now; a restart or a stop doesn't change
/// it.
private struct LastMessage: View {
    let at: UInt64

    var body: some View {
        let date = Date(timeIntervalSince1970: TimeInterval(at) / 1000)
        TimelineView(.periodic(from: .now, by: 60)) { context in
            Text(RelativeAge.short(since: date, now: context.date))
        }
        .help(date.formatted(date: .abbreviated, time: .shortened))
    }
}

extension Checkout {
    /// How a card names where the session runs.
    var label: String {
        switch self {
        case .source: "source"
        case .newWorker: "new worker"
        case .worker(let name): name
        }
    }
}

extension CheckoutChoice {
    /// How a card names where a session not created yet will run, as `Checkout.label` does for one that exists.
    var label: String {
        switch self {
        case .source: "source"
        case .newWorker: "new worker"
        case .worker(let name): name
        }
    }
}
