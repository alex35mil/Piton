import PitonKit
import SwiftUI

/// The Assistant, beside New Session at the top of the sidebar: it's in no project, so it's in none of the list's groups.
/// Pressing it shows it in the window, with ⌘ held on the Mac in the floating panel. It's in the accent while it's open there, with a mark on its corner while it's
/// unread, and a dot under that while its agent works, needs the user, or failed. Its tooltip says the rest (its state,
/// when it last moved, its flag with the note), and its menu is a chat's.
struct AssistantButton: View {
    let store: Store
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.statusLabels) private var labels

    var body: some View {
        if let chat = store.appChat {
            let selected = actions.selected == .chat(chat.chat)
            Button(chat.name, systemImage: ChatSymbol.name(.app) ?? "sparkles") {
                if KeyEquivalents.held.contains(.command) {
                    actions.float(.chat(chat.chat))
                } else {
                    actions.select(chat: chat.chat)
                }
            }
            .buttonStyle(PitonButton(.glyph, role: selected ? .accent : .quiet))
            .focusable(false)
            .overlay(alignment: .topTrailing) {
                if chat.unread {
                    mark(theme.color("unread.background")).accessibilityLabel("Unread")
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if let session = chat.session, session.asks {
                    mark(theme.state(session.state)).accessibilityLabel(labels.word(session))
                }
            }
            .pitonTooltip(tooltip(chat, selected: selected), tap: .containerTaps)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(selected ? .isSelected : [])
            #if os(macOS)
                .pitonContextMenu(SessionMenu.entries(for: .chat(chat.chat), actions: actions))
            #else
                .contextMenu { SessionMenuItems(target: .chat(chat.chat)) }
            #endif
        }
    }

    /// A dot on the symbol's corner, apart from it.
    private func mark(_ color: Color) -> some View {
        Circle()
            .fill(color)
            .frame(width: 7, height: 7)
            .background(Circle().fill(theme.base).padding(-1.5))
            // On the symbol's corner, not its hit room's.
            .padding((theme.control.iconSize - theme.control.iconGlyph) / 2 - 4)
            .allowsHitTesting(false)
    }

    private func tooltip(_ chat: ChatEntry, selected: Bool) -> String {
        let state = chat.session.map(labels.word)
        let moved = chat.messageAt.map { at in
            RelativeAge.ago(since: Date(timeIntervalSince1970: TimeInterval(at) / 1000), now: .now)
        }
        let line = [chat.name, state, moved].compactMap { $0 }.joined(separator: " \u{00b7} ")
        #if os(macOS)
            let floats = selected ? nil : "⌘-click to open floating"
        #else
            let floats: String? = nil
        #endif
        return [line, chat.flag?.text, floats].compactMap { $0 }.joined(separator: "\n")
    }
}

extension SessionEntry {
    /// Whether the Assistant's button has a dot for it: its agent works, needs the user, or failed. Idle and stopped are
    /// how it usually is.
    fileprivate var asks: Bool {
        switch state {
        case .live(let live):
            switch live.status {
            case .needsInput, .working: true
            case .idle, .stopping: false
            }
        case .creating, .failed, .deleteFailed, .clearFailed: true
        case .stopped, .deleting: false
        }
    }
}
