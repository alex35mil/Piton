import PitonKit
import SwiftUI

/// The heading of a session's or a chat's screen on the Mac: its project in small text over its title, and its menu,
/// in the conversation column, so the title starts where the conversation and the box do and the menu ends where they
/// end. It's the detail's top row (`WindowHeader`, the window having no title bar), over the conversation and the
/// widgets' panel alike, level with the sidebar's row, and it drags the window. A screen names its heading
/// (`.sessionHeading`); the detail draws it (`DetailHeading`). A standalone session's project is its own; a parent's
/// chat (an Epic, a parent Task) names its project too; a project's chat and the app's name theirs already, and show the
/// title alone. iOS keeps the navigation bar (its back button on the phone): `SessionView` and `ChatView` put the title
/// there instead.
struct SessionHeading: View {
    let project: String?
    let title: String
    /// What its menu is for.
    let target: SessionMenuTarget
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    /// The session on screen, whose mockups it opens; none for a conversation that's only read.
    private var session: SessionKey? {
        switch target {
        case .session(let key): key
        case .chat(let chat): actions.store.chat(chat)?.session?.key
        case .past: nil
        }
    }

    var body: some View {
        HStack(alignment: .center, spacing: theme.space.s) {
            VStack(alignment: .leading, spacing: 1) {
                if let project {
                    Text(project)
                        .font(typography.content(.caption))
                        .foregroundStyle(theme.dim)
                        .lineLimit(1)
                }
                // Apart from the conversation's text under it: larger and heavier than a message.
                Text(title)
                    .font(typography.content(.headline).weight(.semibold))
                    .foregroundStyle(theme.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .accessibilityAddTraits(.isHeader)
            }
            Spacer(minLength: theme.space.m)
            HStack(spacing: 0) {
                if let session { PreviewsButton(session: session) }
                HeadingMenu(target: target)
            }
        }
        // The cards' and the box's inset in the column, so the title and the menu line up with them.
        .padding(.horizontal, theme.space.l)
        .inConversationColumn()
    }

    /// A project's name, from its source checkout's path.
    static func projectName(_ path: String) -> String { URL(fileURLWithPath: path).lastPathComponent }

    /// A chat's project line: a parent's chat's project; none for a project's (its name is the project's) or the app's.
    static func project(of chat: ChatEntry) -> String? {
        switch chat.scope {
        case .parent(let source, _): projectName(source)
        case .app, .project: nil
        }
    }
}

/// What a screen puts in the detail's heading: its project, its title, and what its menu is for. Never a built menu: the
/// heading takes new content only when it differs, and a view can't say whether it does.
struct HeadingContent: Equatable {
    let project: String?
    let title: String
    let target: SessionMenuTarget
}

/// The shown screen's heading, handed up to the detail's top row.
struct HeadingKey: PreferenceKey {
    static var defaultValue: HeadingContent? { nil }
    static func reduce(value: inout HeadingContent?, nextValue: () -> HeadingContent?) {
        value = value ?? nextValue()
    }
}

/// How far the shown conversation is scrolled from its top, in points: the fade under the heading grows with it, so the
/// first message isn't cut while it's at the top. None for a screen without a conversation, which gets no fade.
struct ScrolledFromTopKey: PreferenceKey {
    static var defaultValue: CGFloat? { nil }
    static func reduce(value: inout CGFloat?, nextValue: () -> CGFloat?) {
        value = value ?? nextValue()
    }
}

extension View {
    /// This screen's heading (the Mac's detail draws it, over the conversation and the widgets): its project, title,
    /// and the session or chat its menu is for.
    func sessionHeading(_ target: SessionMenuTarget, project: String?, title: String) -> some View {
        preference(key: HeadingKey.self, value: HeadingContent(project: project, title: title, target: target))
    }
}

extension View {
    /// What scrolls up under a heading over this fades out on the way, so the conversation's first line never sits against
    /// it. The fade grows with the scroll, from none at the top (the first message shows whole) to its full height once
    /// that much has scrolled under it. `width`: the conversation's, when there's more beside it.
    func fadesUnderHeading(width: CGFloat? = nil) -> some View { modifier(HeadingFade(width: width)) }
}

private struct HeadingFade: ViewModifier {
    let width: CGFloat?
    /// How far the conversation is scrolled from its top (`ScrolledFromTopKey`).
    @State private var scrolled: CGFloat?
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content
            .onPreferenceChange(ScrolledFromTopKey.self) { scrolled = $0 }
            .overlay(alignment: .topLeading) {
                let height = min(max(scrolled ?? 0, 0), theme.space.l)
                if height > 0 {
                    LinearGradient(
                        colors: [theme.base, theme.base.opacity(0)], startPoint: .top, endPoint: .bottom
                    )
                    .frame(width: width, height: height)
                    .allowsHitTesting(false)
                }
            }
    }
}

#if os(macOS)
    /// The Mac's detail under its top row: the shown screen's heading (`HeadingKey`) laid out on the conversation column
    /// the layout gives, or an empty row for a screen with none (a new session's, no selection), so every screen's
    /// content starts at the same height. While the sidebar is hidden it leaves the traffic lights and the sidebar's
    /// toggle room.
    struct DetailHeading<Content: View>: View {
        let column: ConversationColumn
        /// The conversation's area's width, from the detail's leading edge: the panel starts after it.
        let conversationArea: CGFloat
        let sidebarShown: Bool
        @ViewBuilder var content: () -> Content
        @State private var heading: HeadingContent?
        @Environment(\.theme) private var theme

        private var headingColumn: ConversationColumn {
            guard !sidebarShown else { return column }
            let taken =
                WindowHeader<EmptyView>.trafficLightsWidth + theme.length("control.icon.size") + theme.space.s
                // The title is that much into the column.
                - theme.space.l
            let moved = max(taken - column.leading, 0)
            return ConversationColumn(leading: column.leading + moved, width: max(column.width - moved, 0))
        }

        var body: some View {
            VStack(spacing: 0) {
                // The heading keeps to the conversation column: the traffic lights and the toggle (the sidebar hidden) sit over
                // the row, not before the heading. Only where the column is under them does its title start after them.
                WindowHeader(toggle: !sidebarShown, roomBelow: true) {
                    if let heading {
                        SessionHeading(project: heading.project, title: heading.title, target: heading.target)
                            .environment(\.conversationColumn, headingColumn)
                    } else {
                        Spacer(minLength: 0)
                    }
                }
                content()
                    .onPreferenceChange(HeadingKey.self) { heading = $0 }
                    // Over the conversation's area only, never the widgets' panel beside it.
                    .fadesUnderHeading(width: conversationArea)
            }
        }
    }
#endif

/// The heading's menu button: opens the session menu's entries (`SessionMenu`) in Piton's menu, all of them, as they are
/// when it's clicked; a click on it with the menu open closes the menu, as any outside it does. Nothing for a session that's gone.
struct HeadingMenu: View {
    let target: SessionMenuTarget
    @State private var frame: CGRect = .zero
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        if !SessionMenu.entries(for: target, actions: actions).isEmpty {
            Button("Actions", systemImage: "ellipsis", action: open)
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .focusable(false)
                .fixedSize()
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: {
                    frame = $0
                }
        }
    }

    private func open() {
        let entries = SessionMenu.entries(for: target, actions: actions)
        // Never a search field: the session action picker is the searchable list.
        let list = PitonMenuList(
            entries: entries, search: .never, height: .whole, width: .actions, close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: frame, side: .below, content: AnyView(list))
    }
}
