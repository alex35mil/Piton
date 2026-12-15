import PitonKit
import SwiftUI

/// A chat over what's open, without leaving it: centered over the main area, which dims a little; the sidebar stays as
/// it is. Its header names the chat and switches it (the chats around what's on screen first: its parent's, its
/// project's, the app's; then the others), opens it in the window (⌘↩), and closes it (Esc, ⌘W, a click outside). Its
/// body is the chat as the window shows it, without the window's bar (`ChatContent`): the conversation, or the chat's
/// screen before its first message. The chat keeps running after it closes.
struct FloatingChat: View {
    /// How the window shows it.
    enum Presentation {
        /// Over the main area, dimming it (Mac, iPad).
        case floating
        /// As a half-height sheet's content (iPhone): the sheet dims and closes it.
        case sheet

        /// The device's.
        @MainActor static var current: Presentation {
            switch ClientDevice.current {
            case .mac, .ipad: .floating
            case .iphone: .sheet
            }
        }
    }

    let store: Store
    let chat: ChatID
    let presentation: Presentation
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    /// The header's anchor, for the target menu.
    @State private var anchor: CGRect = .zero

    var body: some View {
        switch presentation {
        case .floating: floating
        case .sheet:
            if let entry = store.chat(chat) {
                content(entry).background(theme.color("overlay.background"))
            }
        }
    }

    private var floating: some View {
        GeometryReader { area in
            ZStack {
                theme.scrim
                    .ignoresSafeArea()
                    .onTapGesture { close() }
                    .accessibilityHidden(true)
                if let entry = store.chat(chat) {
                    panel(entry)
                        .frame(
                            width: min(640, max(area.size.width - 64, 320)),
                            height: min(560, max(area.size.height - 112, 280))
                        )
                        .offset(y: -area.size.height * 0.04)
                }
            }
            .frame(width: area.size.width, height: area.size.height)
        }
        .modalDismissal(isPresented: true) { close() }
    }

    private func panel(_ entry: ChatEntry) -> some View {
        content(entry)
            .pitonShape(.m, fill: theme.color("overlay.background"))
            .shadow(color: .black.opacity(0.3), radius: 30, y: 10)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Floating chat: \(entry.name)")
    }

    private func content(_ entry: ChatEntry) -> some View {
        VStack(spacing: 0) {
            header(entry)
            PitonDivider()
            ChatContent(store: store, chat: entry)
                .id(entry.chat)
        }
    }

    private func header(_ entry: ChatEntry) -> some View {
        HStack(spacing: theme.space.s) {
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
            Button("Open in Window", systemImage: "arrow.up.left.and.arrow.down.right") { openInWindow() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .keyboardShortcut(.return, modifiers: .command)
            Button("Close", systemImage: "xmark") { close() }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }

    /// The chats to switch to, nearest first.
    private func targets() {
        let (around, others) = actions.floatingTargets
        func entry(_ chat: ChatEntry) -> MenuEntry {
            MenuEntry(id: "\(chat.chat)", title: chat.name, systemImage: chat.scope == .app ? "sparkle" : "bubble.left")
            {
                actions.floating = chat.chat
            }
        }
        let entries = around.map(entry) + others.filter { $0.chat != chat }.map(entry)
        actions.menu = WindowMenu(
            anchor: anchor, side: .below,
            content: AnyView(PitonMenuList(entries: entries, close: { actions.menu = nil })))
    }

    private func openInWindow() {
        let shown = chat
        close()
        actions.select(chat: shown)
    }

    private func close() { actions.floating = nil }
}
