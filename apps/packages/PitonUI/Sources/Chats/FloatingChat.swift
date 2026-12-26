import PitonKit
import SwiftUI

/// A chat over what's open, without leaving it: a panel over the window (`PitonPanel`), which dims a little (the sidebar
/// too). Its header names the chat and switches it (the chats above what's on screen first: its parent's, its project's,
/// the app's; then the others), opens it in the window (⌘↩), and closes it (Esc, ⌘W, a click outside). Its body is the
/// chat as the window shows it, without the window's heading (`ChatContent`), on the window's canvas, inside the panel's
/// padding: the conversation, or the chat's screen before its first message. The chat keeps running after it closes.
struct FloatingChat: View {
    let store: Store
    let chat: ChatID
    let presentation: PanelPresentation
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    /// The header's anchor, for the target menu.
    @State private var anchor: CGRect = .zero
    /// Its id in the window's modals: its screen takes focus and the keymap's keys while it's the topmost one.
    @State private var modal = UUID()

    var body: some View {
        switch presentation {
        case .floating: floating
        case .sheet:
            if let entry = store.chat(chat) {
                content(entry).background(GridBackground())
            }
        }
    }

    private var floating: some View {
        // On the main area's canvas: the chat reads as it does in the window.
        PitonPanel(surface: .canvas, size: Self.size(in:), close: close) { size in
            if let entry = store.chat(chat) {
                // Its own column: the panel's width less its padding. The conversation and the box keep their own
                // inset (`space.l`) inside a column, so the column starts that much short of the padding.
                let inset = theme.length("panel.padding") - theme.space.l
                content(entry)
                    .environment(
                        \.conversationColumn, ConversationColumn(leading: inset, width: size.width - 2 * inset)
                    )
                    // Its screen is the one in front while it's the topmost modal: its box takes focus and keys.
                    .environment(\.inModal, modal)
                    .accessibilityElement(children: .contain)
                    .accessibilityLabel("Floating chat: \(entry.name)")
            }
        }
        .modalDismissal(isPresented: true, id: modal) { close() }
        .onAppear { actions.floatingModal = modal }
        .onDisappear { if actions.floatingModal == modal { actions.floatingModal = nil } }
    }

    /// The panel's size in the window's `area`: wide enough for a conversation, most of the window's height, with room
    /// around it.
    static func size(in area: CGSize) -> CGSize {
        CGSize(
            width: min(760, max(area.width - 64, 320)),
            height: min(760, max(area.height * 0.8, min(280, area.height - 32))))
    }

    private func content(_ entry: ChatEntry) -> some View {
        VStack(spacing: 0) {
            header(entry)
            ChatContent(store: store, chat: entry)
                .id(entry.chat)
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
    }

    private func header(_ entry: ChatEntry) -> some View {
        PitonPanelHeader {
            Button {
                targets()
            } label: {
                HStack(spacing: theme.space.s) {
                    ChatSymbol(scope: entry.scope)
                    Text(entry.name)
                        .font(typography.content(.callout).weight(.semibold))
                        .foregroundStyle(theme.text)
                        .lineLimit(1)
                    Image(systemName: "chevron.down")
                        .font(.system(size: typography.points(.label)))
                        .foregroundStyle(theme.dim)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                anchor = $0
            }
            Spacer()
            // Its key is the keymap's (`floating_chat.open_in_window`), shown in its tooltip.
            Button("Open in Window", systemImage: "arrow.up.forward.app") { actions.openFloatingInWindow() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .help(help("Open in Window", .openFloatingChatInWindow))
            Button("Close", systemImage: "xmark") { close() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                // Its symbol on the padding line, in line with the box's edge; its hit room reaches past it.
                .glyphEdge()
        }
    }

    /// The chats to switch to, nearest first.
    private func targets() {
        let (around, others) = actions.floatingTargets
        func entry(_ chat: ChatEntry) -> MenuEntry {
            MenuEntry(id: "\(chat.chat)", title: chat.name, systemImage: ChatSymbol.name(chat.scope)) {
                actions.floating = chat.chat
            }
        }
        let entries = around.map(entry) + others.filter { $0.chat != chat }.map(entry)
        actions.menu = WindowMenu(
            anchor: anchor, side: .below,
            content: AnyView(PitonMenuList(entries: entries, close: { actions.menu = nil })))
    }

    /// A button's tooltip: its title, and the key that does it in the floating chat.
    private func help(_ title: String, _ action: AppAction) -> String {
        let chord = actions.keymap.menuChord(for: action, on: [.app, .floatingChat])
        return chord.map { "\(title) (\(KeyEquivalents.display($0)))" } ?? title
    }

    private func close() { actions.floating = nil }
}

/// The floating chat's chat picker (Switch Chat, ⌘T inside it): the chats around what's on screen first, then the
/// others, as the header's menu lists them, without the one it shows. ↩ switches the floating chat to the chat.
struct FloatingChatPicker: View {
    let handler: ActionHandler
    @State private var model: PickerModel

    init(handler: ActionHandler) {
        self.handler = handler
        _model = State(initialValue: PickerModel(Self.page(handler: handler), keymap: handler.keymap))
    }

    var body: some View {
        PickerOverlay(model: model, limit: .shared) { handler.switchingFloatingChat = false }
    }

    @MainActor
    private static func page(handler: ActionHandler) -> PickerPage {
        let (around, others) = handler.floatingTargets
        let shown = handler.floating
        // Weak from here, as in each action: an item never keeps the handler.
        let item = { [weak handler] (chat: ChatEntry) in
            PickerItem(
                id: "\(chat.chat)", title: chat.name,
                subtitle: chat.scope.project.map { URL(fileURLWithPath: $0).lastPathComponent },
                systemImage: ChatSymbol.name(chat.scope),
                actions: [
                    PickerAction(.showSession, title: "Show", systemImage: "arrow.right") { [weak handler] in
                        handler?.switchingFloatingChat = false
                        handler?.floating = chat.chat
                    }
                ])
        }
        let sections = [
            PickerSection("Nearest", items: around.filter { $0.chat != shown }.map(item)),
            PickerSection("Other chats", items: others.filter { $0.chat != shown }.map(item)),
        ].filter { !$0.items.isEmpty }
        return PickerPage(
            context: .sessionPicker, title: "Switch Chat", placeholder: "Search chats", sections: sections,
            empty: "No other chats")
    }
}
