import PitonKit
import SwiftUI

extension View {
    /// Makes this view an area the focus moves to by direction (`AppAction.focus`), as large as it is, with an outline while it
    /// has the focus. `outlined` is false where something else in it says so: the prompt box's caret, the mockup's own edge, a session's card or a
    /// widget (`tileFocus`).
    func focusArea(_ area: FocusArea, isEnabled: Bool = true, outlined: Bool = true) -> some View {
        modifier(FocusAreaModifier(area: area, isEnabled: isEnabled, outlined: outlined))
    }
}

private struct FocusAreaModifier: ViewModifier {
    let area: FocusArea
    let isEnabled: Bool
    let outlined: Bool
    @Environment(ActionHandler.self) private var actions
    @Environment(\.inModal) private var inModal
    @Environment(\.theme) private var theme
    @State private var id = UUID()

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                actions.measured(areaView: id, $0)
            }
            .onAppear { register(isEnabled) }
            .onChange(of: isEnabled) { _, now in register(now) }
            .onDisappear { actions.unregister(areaView: id) }
            .overlay {
                // By touch alone there are no keys to say where they go.
                if outlined, isEnabled, PhysicalKeys.present, actions.showsFocus(area, in: inModal) {
                    Rectangle()
                        .strokeBorder(theme.accent.fg, lineWidth: theme.borderWidth)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
    }

    private func register(_ enabled: Bool) {
        if enabled {
            actions.register(areaView: id, area, in: inModal)
        } else {
            actions.unregister(areaView: id)
        }
    }
}

/// The plain keys of an area with the focus that nothing is typed in: ↑ and ↓ go through what it has, ↩ takes the one they're on,
/// → and ← expand and collapse the sidebar's pile of shipped sessions they're in, Esc goes back to the prompt box, or the question over it. A key the user bound there is the keymap's.
@MainActor
final class AreaKeys: OverlayKeys {
    enum Area {
        case sidebar, widgets, comments
        /// A conversation that's only read: no prompt box has the arrows.
        case reading
    }

    private let area: Area
    private let actions: ActionHandler

    init(_ area: Area, _ actions: ActionHandler) {
        self.area = area
        self.actions = actions
    }

    var chords: [KeyChord] {
        let own: [KeyChord] =
            switch area {
            case .sidebar:
                [KeyChord(.up), KeyChord(.down), KeyChord(.right), KeyChord(.left), KeyChord(.return)]
            case .comments: [KeyChord(.up), KeyChord(.down), KeyChord(.return)]
            case .widgets: [KeyChord(.up), KeyChord(.down), KeyChord(.return), KeyChord(.space)]
            case .reading: [KeyChord(.up), KeyChord(.down)]
            }
        let free = own.filter { actions.keymap.resolve(KeySequence($0), on: actions.path) == .unbound }
        // Slid in over the conversation, the widgets are a modal: the keymap has no keys then, nor its own to go back.
        let back = actions.widgetsSlidIn ? actions.chords(for: .focus(.left)) : []
        // The marks of a search go first.
        return free + back
            + (actions.canRun(.closeFind) || !actions.canLeaveArea ? [] : [KeyChord(.escape)])
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        if chord == KeyChord(.escape) || (actions.widgetsSlidIn && actions.chords(for: .focus(.left)).contains(chord)) {
            actions.leaveArea()
            return true
        }
        switch area {
        case .sidebar:
            if chord == KeyChord(.return) {
                actions.openOutlinedRow()
            } else if chord == KeyChord(.right) {
                if let pile = actions.outlinedPile { actions.expand(pile) }
            } else if chord == KeyChord(.left) {
                if let pile = actions.outlinedPile { actions.collapse(pile) }
            } else {
                actions.moveOutlinedRow(by: chord == KeyChord(.up) ? -1 : 1)
            }
        case .widgets:
            if chord == KeyChord(.up) || chord == KeyChord(.down) {
                actions.moveOutlinedWidget(by: chord == KeyChord(.up) ? -1 : 1)
            } else {
                actions.toggleOutlinedWidget()
            }
        case .reading: actions.perform(chord == KeyChord(.up) ? .scrollLineUp : .scrollLineDown)
        case .comments:
            guard let model = actions.reviewPanel else { return true }
            if chord == KeyChord(.return) {
                if let comment = model.selectedComment { Task { await model.select(comment) } }
            } else if let comment = model.comment(after: chord == KeyChord(.up) ? -1 : 1) {
                Task { await model.select(comment, opening: false) }
            }
        }
        return true
    }
}
