import PitonKit
import SwiftUI

/// A project's or a parent's chat in the session list (the Assistant is `AssistantButton`). An Epic's or a parent Task's that
/// ran is a session card (`CardLines`), its kind as a chip where a session has its worker's name. A project's chat, a parent's
/// before its first run, and a parent's with compact cards are one line: a project's symbol or the kind in front of the name,
/// then its session's status dot until it's stopped, a parent's reference, and when it last moved, with a flag's line under
/// it (`FlagLine`). Only the title gives way when the row is narrow. Selection is the tile's own (`PitonTile`'s `.selected`:
/// square leading corners and the full-height accent bar).
struct ChatRow: View {
    let chat: ChatEntry
    let selected: Bool
    let cards: SessionCards
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.statusLabels) private var labels

    var body: some View {
        Group {
            if let session = cardSession {
                CardLines(
                    word: labels.word(session), state: session.state, title: chat.name, reference: reference,
                    flag: chat.flag, at: chat.messageAt
                ) {
                    if let kind = chat.parentKind { ParentKindChip(kind: kind).keepsLineHeight() }
                } marks: {
                    EmptyView()
                } trailing: {
                    EmptyView()
                }
                .padding(.vertical, theme.space.s + 2)
            } else {
                VStack(alignment: .leading, spacing: theme.space.xs + 2) {
                    line
                    if let flag = chat.flag { FlagLine(flag: flag) }
                }
                .padding(.vertical, theme.space.s)
            }
        }
        .padding(.leading, theme.space.m + 2)
        .padding(.trailing, theme.space.m)
        .pitonTile(selected ? .selected : .plain, clickable: true)
        .unreadBell(chat.unread)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// The session a parent's card is about; nil for a chat drawn as one line.
    private var cardSession: SessionEntry? {
        switch (chat.subject, cards) {
        case (.parent, .normal): chat.session
        case (.parent, .compact), (.app, _), (.project, _): nil
        }
    }

    private var reference: String? {
        switch chat.subject {
        case .parent(_, let item): item.reference
        case .app, .project: nil
        }
    }

    private var line: some View {
        HStack(spacing: theme.space.s + 2) {
            ChatSymbol(subject: chat.subject)
            if let kind = chat.parentKind { ParentKindChip(kind: kind).keepsLineHeight() }
            Text(chat.name)
                .font(typography.content(.sessionCardTitle))
                .foregroundStyle(theme.text)
                .lineLimit(1)
                .truncationMode(.tail)
                .layoutPriority(1)
            Spacer(minLength: theme.space.s)
            if let session = chat.session, !session.isStopped {
                StatusDot(state: session.state)
                    .fixedSize()
            }
            if let reference {
                Text(reference)
                    .font(typography.data(.caption))
                    .foregroundStyle(theme.secondary)
                    .fixedSize()
            }
            if let at = chat.messageAt { ChatAge(at: at) }
        }
    }
}

/// What a parent is (Epic, Task), as a chip, so it isn't read as a worker's name.
struct ParentKindChip: View {
    let kind: SessionGroup.Kind

    var body: some View { PitonChip(kind.label).fixedSize() }
}

/// A chat's symbol in front of its name, small and quiet: the app's sparkles, a project's dotted square. A parent's chat
/// has none: its kind tag says what it is.
struct ChatSymbol: View {
    let subject: ChatSubject
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        if let name = Self.name(subject) {
            Image(systemName: name)
                .font(.system(size: typography.points(.caption), weight: .regular))
                .foregroundStyle(theme.dim)
                .accessibilityHidden(true)
        }
    }

    static func name(_ subject: ChatSubject) -> String? {
        switch subject {
        case .app: "sparkles"
        case .project: "app.background.dotted"
        case .parent: nil
        }
    }
}

/// When a chat's conversation last moved, relative to now.
private struct ChatAge: View {
    let at: UInt64
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        let date = Date(timeIntervalSince1970: TimeInterval(at) / 1000)
        TimelineView(.periodic(from: .now, by: 60)) { context in
            Text(RelativeAge.short(since: date, now: context.date))
                .lineLimit(1)
        }
        .fixedSize()
        .font(typography.data(.caption))
        .foregroundStyle(theme.dim)
        .help(date.formatted(date: .abbreviated, time: .shortened))
    }
}

/// One row of a parent's group in the session list, indented by its depth, with its slice of the groups' hairlines in
/// the indent: each enclosing group's line runs down past it to a later child (`through`, `beside`) or turns into it
/// (`turn`, the group's last child), and a head with children starts its own line under it. Each row is its own list
/// row, so the slices meet across the rows' gap: a slice reaches up into the gap above (`gap`). No frame: the indent
/// and the lines are the grouping. Applied as `.groupRails(line)`.
struct GroupRails: ViewModifier {
    let line: GroupLine
    @Environment(\.theme) private var theme

    /// How far each level sits in from the one above.
    private var indent: CGFloat { theme.space.m + 2 }
    /// Where a level's line runs: inside its indent, a little in from its head's edge.
    private var inset: CGFloat { theme.space.s - 2 }
    /// The gap between two of a group's rows the slice reaches up into: a group row's top inset, its bottom one being 0
    /// (`listRowStyle(.inGroup)`).
    private var gap: CGFloat { ListRowSpacing.gap }
    /// Where a turn meets its row: a chat row's or a card's first line, or a shorter row's middle.
    private var turnAt: CGFloat { 18 }

    func body(content: Content) -> some View {
        content
            .padding(.leading, CGFloat(line.depth) * indent)
            .background(alignment: .topLeading) {
                GeometryReader { proxy in
                    let height = proxy.size.height
                    Path { path in
                        for (level, rail) in line.rails.enumerated() {
                            let x = CGFloat(level) * indent + inset
                            switch rail {
                            case .through, .beside:
                                path.move(to: CGPoint(x: x, y: -gap))
                                path.addLine(to: CGPoint(x: x, y: height))
                            case .turn:
                                let y = min(turnAt, height / 2)
                                let corner = theme.space.xs
                                path.move(to: CGPoint(x: x, y: -gap))
                                path.addLine(to: CGPoint(x: x, y: y - corner))
                                path.addQuadCurve(
                                    to: CGPoint(x: x + corner, y: y), control: CGPoint(x: x, y: y))
                                path.addLine(to: CGPoint(x: (CGFloat(level) + 1) * indent, y: y))
                            case .none:
                                break
                            }
                        }
                        // A head with children: its own line starts under it, at the next level.
                        if line.opensGroup {
                            let x = CGFloat(line.depth) * indent + inset
                            path.move(to: CGPoint(x: x, y: height - 2))
                            path.addLine(to: CGPoint(x: x, y: height))
                        }
                    }
                    .stroke(theme.hairline, lineWidth: theme.gridLineWidth * 2)
                }
            }
    }
}

extension View {
    /// This row as one of a parent's group (`GroupRails`): indented by its depth, the groups' hairlines beside it.
    func groupRails(_ line: GroupLine) -> some View {
        modifier(GroupRails(line: line))
    }
}

/// A parent's group before it has a chat: its kind, reference, and title, selecting nothing.
struct ParentHeader: View {
    let parent: SessionGroup.Parent
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(spacing: theme.space.s) {
            ParentKindChip(kind: parent.kind).keepsLineHeight()
            Text(parent.title)
                .font(typography.content(.sessionCardTitle).weight(.semibold))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
            Spacer(minLength: theme.space.s)
            if let reference = parent.reference {
                Text(reference)
                    .font(typography.data(.caption))
                    .foregroundStyle(theme.secondary)
            }
        }
        .padding(.vertical, theme.space.s)
        .padding(.leading, theme.space.m + 2)
        .padding(.trailing, theme.space.m)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

extension SessionGroup.Kind {
    /// Its tag in the list: before a parent's title.
    var label: String {
        switch self {
        case .epic: "Epic"
        case .task: "Task"
        }
    }
}
