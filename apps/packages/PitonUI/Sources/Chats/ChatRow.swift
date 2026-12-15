import PitonKit
import SwiftUI

/// A chat in the session list: one compact tile with its symbol and the name the daemon gives it ("Piton", "Kiddo's
/// Agent", a parent's title), a parent's kind tag in front of the title and its reference after, the status dot while
/// its session runs, and when it last moved. A chat that never ran shows neither. Selection is the tile's own
/// (`PitonTile`'s `.selected`: square leading corners and the full-height accent bar).
struct ChatRow: View {
    let chat: ChatEntry
    let selected: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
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
            if let live = chat.live {
                PitonStatusDot(color: theme.status(live.status), label: live.status.label)
            }
            if case .parent(_, let item) = chat.scope, let reference = item.reference {
                Text(reference)
                    .font(typography.data(.caption))
                    .foregroundStyle(theme.secondary)
                    .fixedSize()
            }
            if let at = chat.messageAt { ChatAge(at: at) }
        }
        .padding(.vertical, padding)
        .padding(.leading, theme.space.m + 2)
        .padding(.trailing, theme.space.m)
        .pitonTile(selected ? .selected : .plain, clickable: true)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// The app's chat stands out a little: it heads the whole list.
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

/// A chat's symbol, in the accent color: the app's spark, or a speech bubble for a project's or a parent's.
struct ChatSymbol: View {
    let scope: ChatScope
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: name)
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(theme.accent.fg)
            .frame(height: 0)
            .accessibilityHidden(true)
    }

    private var name: String {
        switch scope {
        case .app: "sparkle"
        case .project, .parent: "bubble.left"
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
        }
        .font(typography.data(.caption))
        .foregroundStyle(theme.dim)
        .help(date.formatted(date: .abbreviated, time: .shortened))
    }
}

/// A parent's group in the session list: its head (the parent's chat, or a header with its kind, reference, and title
/// while it has none), then its children indented under it, with one hairline from under the head down to the last
/// child, turning into the middle of that child's leading edge. No frame: the indent and the line are the grouping.
struct ParentGroup<Head: View, Child: View>: View {
    let children: [GroupedSessions.Child]
    @ViewBuilder var head: () -> Head
    @ViewBuilder var child: (GroupedSessions.Child) -> Child
    @Environment(\.theme) private var theme
    /// The middle of the last child's head (its card, or a nested group's head), from the top of the children's stack.
    @State private var lastMiddle: CGFloat = 0

    /// How far the children sit in from the head's leading edge.
    private var indent: CGFloat { theme.space.m + 2 }
    /// Where the hairline runs: inside the indent, a little in from the head's edge.
    private var rail: CGFloat { theme.space.s - 2 }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s - 2) {
            head()
            if !children.isEmpty {
                VStack(alignment: .leading, spacing: theme.space.s - 2) {
                    ForEach(children) { item in
                        child(item)
                            .anchorPreference(key: LastChildMiddle.self, value: .bounds) { anchor in
                                item.id == children.last?.id ? [anchor] : []
                            }
                    }
                }
                .padding(.leading, indent)
                .backgroundPreferenceValue(LastChildMiddle.self) { anchors in
                    GeometryReader { proxy in
                        if let last = anchors.first {
                            let frame = proxy[last]
                            // A nested group's head is its first line: the turn meets it, not the group's middle.
                            let middle = frame.minY + min(frame.height, headHeight) / 2
                            Rail(depth: middle + theme.space.s - 2, run: indent - rail, corner: theme.space.xs)
                                .stroke(theme.hairline, lineWidth: theme.gridLineWidth * 2)
                                .frame(width: indent, alignment: .leading)
                                .offset(x: rail, y: -(theme.space.s - 2))
                        }
                    }
                }
            }
        }
        .accessibilityElement(children: .contain)
    }

    /// The height of a group's first line: a chat row or a session card's top. A card shorter than this is met in its
    /// own middle.
    private var headHeight: CGFloat { 36 }
}

/// The hairline of a group: down from its top, then a rounded turn into the last child's leading edge.
private struct Rail: Shape {
    /// From the line's top to where it turns.
    let depth: CGFloat
    /// From the line to the child's edge.
    let run: CGFloat
    let corner: CGFloat

    func path(in rect: CGRect) -> Path {
        var path = Path()
        path.move(to: CGPoint(x: 0, y: 0))
        path.addLine(to: CGPoint(x: 0, y: max(depth - corner, 0)))
        path.addQuadCurve(to: CGPoint(x: corner, y: depth), control: CGPoint(x: 0, y: depth))
        path.addLine(to: CGPoint(x: run, y: depth))
        return path
    }
}

/// The last child's bounds, for its group's hairline.
private struct LastChildMiddle: PreferenceKey {
    static let defaultValue: [Anchor<CGRect>] = []
    static func reduce(value: inout [Anchor<CGRect>], nextValue: () -> [Anchor<CGRect>]) {
        value += nextValue()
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
