import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#endif

extension EnvironmentValues {
    /// How long after Stop comes in another button's place a press may still be meant for that one, in place of the time the
    /// presses of a double one can be apart (`StopButton.doublePress`).
    @Entry var pressMeantForAnother: Duration?
}

/// The one button at the end of a prompt box's row: Send, or while the agent works Stop with nothing to send and Steer with
/// something.
struct PromptSendButton: View {
    let send: PromptSend
    /// Nothing to send.
    let empty: Bool
    let submit: (SendMode) -> Void

    /// Which it is.
    enum Kind: Equatable {
        case send
        case stop
        case steer

        init(working: Bool, empty: Bool) {
            switch (working, empty) {
            case (false, _): self = .send
            case (true, true): self = .stop
            case (true, false): self = .steer
            }
        }
    }

    var body: some View {
        switch send {
        case .first: sendButton
        case .live(let working, _, let stop, _, _):
            switch Kind(working: working, empty: empty) {
            case .send: sendButton
            case .stop: StopButton(stop: stop)
            case .steer: SteerButton(send: submit, stop: stop)
            }
        }
    }

    private var sendButton: some View {
        Button("Send", systemImage: "arrow.up") { submit(.prompt) }
            .buttonStyle(PitonButton(prompt: .icon, tone: .send))
            .disabled(empty)
    }
}

/// Stops the agent. It comes in Steer's or Send's place as the box empties, under the finger that sent: a press meant for
/// those, the second of a double one, does nothing.
private struct StopButton: View {
    let stop: () -> Void
    @State private var appeared = ContinuousClock.now
    @Environment(ActionHandler.self) private var actions
    @Environment(\.pressMeantForAnother) private var pressMeantForAnother

    var body: some View {
        Button("Stop", systemImage: "stop.fill") {
            guard appeared.duration(to: .now) >= pressMeantForAnother ?? Self.doublePress else { return }
            stop()
        }
        .buttonStyle(PitonButton(prompt: .icon, tone: .role(.danger)))
        .pitonTooltip(
            actions.help("Stop", .stopAgent, on: KeymapContext.prompt.path), tap: .containerTaps
        )
        .onAppear { appeared = .now }
    }

    /// How far apart the presses of a double one can be: half a second, or the user's double-click time where that's longer.
    static var doublePress: Duration {
        let least = Duration.milliseconds(500)
        #if os(macOS)
            // Read each time: the user can change it.
            return max(least, .seconds(NSEvent.doubleClickInterval))
        #else
            return least
        #endif
    }
}

/// Steer, with the rest in its menu: the symbol steers now, and a caret beside it opens the menu (Steer now, Follow up after,
/// and Stop, apart from them). One solid button with two sides and a rule between them, or, where it's touched, two
/// with a gap.
private struct SteerButton: View {
    let send: (SendMode) -> Void
    let stop: () -> Void
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(\.promptControlsLayout) private var layout
    @Environment(\.isEnabled) private var isEnabled
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        Group {
            let height = layout.height(theme)
            switch layout {
            case .row:
                // One surface under both sides: the send button's.
                let colors = ButtonColors(.prompt(.icon, .send), enabled: isEnabled, theme: theme)
                HStack(spacing: 0) {
                    steer.buttonStyle(PitonButton(prompt: .side(width: height), tone: .send))
                    Rectangle()
                        .fill(colors.text.opacity(0.35))
                        .frame(width: theme.borderWidth, height: height * 0.55)
                    more.buttonStyle(PitonButton(prompt: .side(width: height * 0.75), tone: .send))
                }
                .background(colors.fill, in: PitonShape(.s, in: theme))
            case .touch:
                HStack(spacing: theme.space.xs) {
                    steer.buttonStyle(PitonButton(prompt: .icon, tone: .send))
                    more.buttonStyle(PitonButton(prompt: .icon, tone: .send))
                }
            }
        }
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
        }
    }

    private var steer: some View {
        Button("Steer", systemImage: "arrow.turn.up.right") { send(.steer) }
    }

    private var more: some View {
        Button(action: openMenu) {
            Label("More", systemImage: "chevron.down")
                .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .semibold))
        }
    }

    private func openMenu() {
        let list = PitonMenuList(
            entries: [
                MenuEntry(
                    id: "steer", title: "Steer now", systemImage: "arrow.turn.up.right", shortcut: key(.sendOrSteer)
                ) { send(.steer) },
                MenuEntry(
                    id: "follow", title: "Follow up after", systemImage: "text.append", shortcut: key(.sendOrFollowUp)
                ) { send(.followUp) },
                MenuEntry(
                    id: "stop", title: "Stop", systemImage: "stop.fill", shortcut: key(.stopAgent), role: .danger,
                    section: .untitled("stop"), run: stop),
            ], close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: frame, content: AnyView(list))
    }

    /// The key that does the same from the box, where there's a keyboard for it.
    private func key(_ action: AppAction) -> KeySequence? {
        #if os(iOS)
            switch HardwareKeyboard.shared.state {
            case .connected: break
            case .absent: return nil
            }
        #endif
        return actions.keymap.sequences(for: action, on: KeymapContext.prompt.path).first?.sequence
    }
}
