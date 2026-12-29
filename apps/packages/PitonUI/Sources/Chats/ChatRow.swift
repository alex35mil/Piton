import PitonKit
import SwiftUI

/// A chat in the session list: a compact tile, one line but a parent's with a stage, with the name the daemon gives it ("Assistant", "kiddo's
/// agent", a parent's title), the app's or a project's symbol in front of it, a parent's kind tag in front of the title and its reference after, its session's
/// status dot until it's stopped (starting and failed too, as a thread's), and when it last moved. A parent whose stage shows has it on a second line, with the dot, the reference, and the time. A chat that never ran
/// shows neither. A flagged one has its flag's line under it (`FlagLine`). Only the title gives way when the row is narrow. Selection is the tile's own (`PitonTile`'s `.selected`: square leading corners and the full-height accent
/// bar).
struct ChatRow: View {
    let chat: ChatEntry
    let selected: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.statusLabels) private var labels

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs + 2) {
            line
            if let flag = chat.flag { FlagLine(flag: flag) }
        }
        .padding(.vertical, padding)
        .padding(.leading, theme.space.m + 2)
        .padding(.trailing, theme.space.m)
        .pitonTile(selected ? .selected : .plain, clickable: true)
        .unreadBell(chat.unread)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// The stage of a parent's work, when it shows.
    private var stage: WorkStage? { chat.session?.stage }

    @ViewBuilder private var line: some View {
        HStack(spacing: theme.space.s + 2) {
            ChatSymbol(scope: chat.scope)
            if let kind = chat.parentKind {
                SectionLabel(kind.label, color: theme.dim)
                    .fixedSize()
            }
            Text(chat.name)
                .font(typography.content(.sessionCardTitle).weight(weight))
                .foregroundStyle(theme.text)
                .lineLimit(1)
                .truncationMode(.tail)
                .layoutPriority(1)
            Spacer(minLength: theme.space.s)
            if stage == nil {
                dot
                marks
            }
        }
        // A word beside the title would leave none of it on a narrow list.
        if let stage {
            HStack(spacing: theme.space.s + 2) {
                HStack(spacing: theme.space.s) {
                    dot
                    SectionLabel(
                        labels.word(stage), color: chat.session.map { theme.state($0.state) } ?? theme.dim)
                }
                Spacer(minLength: theme.space.s)
                marks
            }
        }
    }

    @ViewBuilder private var dot: some View {
        if let session = chat.session, !session.isStopped {
            StatusDot(state: session.state)
                .fixedSize()
        }
    }

    /// A parent's reference, and when it last moved.
    @ViewBuilder private var marks: some View {
        if case .parent(_, let item) = chat.scope, let reference = item.reference {
            Text(reference)
                .font(typography.data(.caption))
                .foregroundStyle(theme.secondary)
                .fixedSize()
        }
        if let at = chat.messageAt { ChatAge(at: at) }
    }

    /// The Assistant stands out a little: it heads the whole list.
    private var weight: Font.Weight {
        switch chat.scope {
        case .app: .semibold
        case .project, .parent: .regular
        }
    }

    private var padding: CGFloat {
        switch chat.scope {
        case .app: theme.space.s + 3
        case .project, .parent: theme.space.s
        }
    }
}

/// A chat's symbol in front of its name, small and quiet: the app's sparkles, a project's dotted square. A parent's chat
/// has none: its kind tag says what it is.
struct ChatSymbol: View {
    let scope: ChatScope
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        if let name = Self.name(scope) {
            Image(systemName: name)
                .font(.system(size: typography.points(.caption), weight: .regular))
                .foregroundStyle(theme.dim)
                .accessibilityHidden(true)
        }
    }

    static func name(_ scope: ChatScope) -> String? {
        switch scope {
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
    private var gap: CGFloat { 4 }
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
            SectionLabel(parent.kind.label, color: theme.dim)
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
