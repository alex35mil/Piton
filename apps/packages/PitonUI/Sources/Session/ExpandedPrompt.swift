import PitonKit
import SwiftUI

/// A prompt box opened over the whole window, for a long draft (`prompt.toggle_full_window`): the box itself, drawn there
/// instead of in its screen, so it's the same draft on the same text view. The window's `ActionHandler` holds the one
/// that's open, a layer of the window as the Inspector is, and `WindowOverlays` draws it.
@MainActor
@Observable
final class ExpandedPrompt {
    /// What its box is inside of, as a modal's id is (`inModal`): the box of the screen under it isn't in front then.
    let place = UUID()
    /// The box it's the box of.
    @ObservationIgnored let owner: PromptBoxMemory
    /// The box as it's drawn over the window, kept current by the one in the screen.
    var box: AnyView

    init(owner: PromptBoxMemory, box: AnyView) {
        self.owner = owner
        self.box = box
    }
}

/// The expanded prompt: the canvas over all of the window, and the box in a column as wide as the conversation's, from the
/// window's top to its bottom, or to the on-screen keyboard.
struct ExpandedPromptView: View {
    let store: Store
    let prompt: ExpandedPrompt
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        VStack(spacing: 0) {
            #if os(macOS)
                // The window has no title bar: this is its top row.
                WindowHeader { Spacer(minLength: 0) }
            #else
                // Off the status bar, or the iPhone's sheet's grabber.
                Color.clear.frame(height: theme.space.m)
            #endif
            prompt.box
                .padding(.horizontal, theme.space.l)
                .frame(maxWidth: CGFloat(LayoutPreferences().columnMaxWidth(store.daemon)))
                .frame(maxWidth: .infinity)
                .padding(.bottom, theme.space.s)
        }
        .background { GridBackground().ignoresSafeArea() }
        #if os(macOS)
            .ignoresSafeArea(.container, edges: .top)
        #endif
        .contentShape(Rectangle())
        .environment(\.inModal, prompt.place)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Expanded prompt")
        // Not under a dialog or a picker of its own, which VoiceOver couldn't reach.
        .accessibilityAddTraits(actions.isFront(prompt.place) ? .isModal : [])
    }
}
