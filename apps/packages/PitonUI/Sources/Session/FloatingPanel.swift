import PitonKit
import SwiftUI

/// A session, a chat, or a draft over what's open, without leaving it: a panel over the window (`PitonPanel`), which dims
/// a little (the sidebar too), or a sheet on the iPhone. Its header names what it shows and switches it (Switch Session),
/// has the session's or chat's menu, opens it in the window, and closes it (Esc, ⌘W, a click outside). Its body is the
/// screen as the window shows it, without the window's heading, on the window's canvas, inside the panel's padding. A
/// session keeps running after it closes. It has neither the session's widgets nor the explorer: those are the window's.
struct FloatingPanel: View {
    let store: Store
    let screen: SessionScreen
    let presentation: PanelPresentation
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    /// Its id in the window's modals: its screen takes focus and the keymap's keys while it's the topmost one.
    @State private var modal = UUID()

    var body: some View {
        presented
            .modalDismissal(isPresented: true, id: modal) { actions.closeFloating() }
            .onAppear { actions.floatingModal = modal }
            .onDisappear { if actions.floatingModal == modal { actions.floatingModal = nil } }
    }

    @ViewBuilder private var presented: some View {
        switch presentation {
        case .floating: floating
        case .sheet: panel.background(GridBackground())
        }
    }

    private var floating: some View {
        // On the main area's canvas: the screen reads as it does in the window.
        PitonPanel(surface: .canvas, size: Self.size(in:), close: actions.closeFloating) { size in
            // Its own column: the panel's width less its padding. The conversation and the box keep their own
            // inset (`space.l`) inside a column, so the column starts that much short of the padding.
            let inset = theme.length("panel.padding") - theme.space.l
            panel
                .environment(\.conversationColumn, ConversationColumn(leading: inset, width: size.width - 2 * inset))
                .accessibilityElement(children: .contain)
                .accessibilityLabel("Floating panel: \(title.text)")
        }
    }

    /// The panel's size in the window's `area`: wide enough for a conversation, most of the window's height, with room
    /// around it.
    static func size(in area: CGSize) -> CGSize {
        CGSize(
            width: min(760, max(area.width - 64, 320)),
            height: min(760, max(area.height * 0.8, min(280, area.height - 32))))
    }

    private var panel: some View {
        VStack(spacing: 0) {
            header
            content
                // The box's room below, the panel's padding, as at its sides (it keeps `space.s` under itself); on the
                // iPhone's sheet the box keeps its own.
                .padding(
                    .bottom,
                    {
                        switch presentation {
                        case .floating: theme.length("panel.padding") - theme.space.s
                        case .sheet: 0
                        }
                    }())
        }
        // Its screen is the one in front while it's the topmost modal: its box takes focus and keys.
        .environment(\.inModal, modal)
    }

    /// What it shows, as the window's detail does: a session in any state, a chat, or a new session's prompt.
    @ViewBuilder private var content: some View {
        switch screen {
        case .session(let session):
            SessionView(store: store, session: session, chrome: .none).id(session)
        case .chat(let id):
            if let chat = store.chat(id) {
                ChatContent(store: store, chat: chat).id(id)
            }
        case .newSession(let prompt):
            NewSessionView(store: store, prompt: prompt) { created in actions.floatCreated(created, from: prompt) }
                .id(prompt.id)
        case .past(let past):
            PastConversationView(store: store, past: past, chrome: .none).id(past)
        }
    }

    // MARK: Header

    private var header: some View {
        PitonPanelHeader {
            Button {
                actions.perform(.switchSession)
            } label: {
                HStack(spacing: theme.space.s) {
                    if let scope = title.scope { ChatSymbol(scope: scope) }
                    VStack(alignment: .leading, spacing: 1) {
                        if let project = title.project {
                            Text(project)
                                .font(typography.content(.caption))
                                .foregroundStyle(theme.dim)
                                .lineLimit(1)
                        }
                        Text(title.text)
                            .font(typography.content(.callout).weight(.semibold))
                            .foregroundStyle(theme.text)
                            .lineLimit(1)
                    }
                    Image(systemName: "chevron.down")
                        .font(.system(size: typography.points(.label)))
                        .foregroundStyle(theme.dim)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .pitonTooltip(help("Switch Session", .switchSession), tap: .containerTaps)
            Spacer()
            if let target = title.target { HeadingMenu(target: target) }
            Button("Open in Window", systemImage: "arrow.up.forward.app") { actions.openFloatingInWindow() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .pitonTooltip(help("Open in Window", .openFloatingInWindow), tap: .containerTaps)
            Button("Close", systemImage: "xmark") { actions.closeFloating() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                // Its symbol on the padding line, in line with the box's edge; its hit room reaches past it.
                .glyphEdge()
        }
    }

    /// What the header says, as the window's heading does.
    private struct Title {
        var project: String?
        let text: String
        /// A chat's, for its symbol.
        var scope: ChatScope?
        /// What its menu is for; none for a session not created yet.
        var target: SessionMenuTarget?
    }

    private var title: Title {
        switch screen {
        case .session(let key):
            let session = store.entry(key)
            return Title(
                project: session.map { SessionHeading.projectName($0.project) },
                text: session?.displayTitle ?? "Session", target: .session(key))
        case .chat(let id):
            let chat = store.chat(id)
            return Title(
                project: chat.flatMap(SessionHeading.project(of:)), text: chat?.name ?? "Chat", scope: chat?.scope,
                target: .chat(id))
        case .newSession(let prompt):
            return Title(project: SessionHeading.projectName(prompt.session.project), text: "New Session")
        case .past(let past):
            return Title(
                project: past.project.map(SessionHeading.projectName), text: past.title,
                target: .session(past.session))
        }
    }

    /// A button's tooltip: its title, and the key that does it in the panel.
    private func help(_ title: String, _ action: AppAction) -> String {
        let chord = actions.keymap.menuChord(for: action, on: [.app, .floatingPanel])
        return chord.map { "\(title) (\(KeyEquivalents.display($0)))" } ?? title
    }
}
