import PitonKit
import SwiftUI

/// The detail beside the session list: the conversation column (the conversation's items and the prompt box), at most the host's
/// `workspace.conversation.max_width` wide (`LayoutPreferences`), centered on the window rather than on the detail, so the
/// sidebar doesn't push it off center (`ConversationLayout` places it); and the side panel of the selected session's widgets.
///
/// - **Mac:** the panel is docked to the column's right edge. When the window can't hold both, the column moves left
///   only as far as it must, then narrows; when it would get narrower than `layout.column.min.width`, the panel isn't
///   shown. With no session selected there's no panel, nor beside an open Review Panel.
/// - **Touch:** the panel slides in over the conversation from the right edge: a leftward swipe starting anywhere over
///   the conversation pulls it in (`PanelSwipe`), a rightward one or a tap on the scrim puts it away. The session's
///   "…" menu opens it too (`ActionHandler.contextShown`).
/// - **Review Panel:** beside the conversation, the column is at the detail's leading edge at the width it had, without the
///   widgets, and the panel has the rest from top to bottom (`PreviewPanelSplit`); it slides there and back (`PanelSlide`). Over
///   the window, nothing here moves. The panel is the window's (`RootView`); this measures the room it has.
///
/// It owns the arrangement only: the views inside place themselves in the column with `.inConversationColumn()`, so
/// a scroll view can still span the conversation's whole area (it scrolls with the pointer anywhere in it) while its
/// content keeps to the column.
struct SessionLayout<Content: View>: View {
    let store: Store
    /// The selected session, whose context the panel shows; nil: no panel.
    let session: SessionKey?
    @ViewBuilder var content: () -> Content
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions
    @Environment(\.windowWidth) private var windowWidth
    /// Whether the window's sidebar is shown: the heading's row leaves the traffic lights room when it isn't.
    @Environment(\.sidebarShown) private var sidebarShown
    /// The detail's width.
    @State private var detail: Double = 0
    /// The sidebar's width, 0 while it's hidden: what it is at rest, not on its way in or out, or a panel that has room only
    /// without the sidebar would come for a moment.
    @State private var sidebar: Double = 0
    #if os(iOS)
        /// The panel's visible width while a finger moves it; nil otherwise.
        @State private var dragged: CGFloat?
    #endif

    private var maxWidth: Double { Double(LayoutPreferences().columnMaxWidth(store.daemon)) }

    var body: some View {
        GeometryReader { geometry in
            let layout = layout(geometry)
            #if os(macOS)
                // The window has no title bar: the detail's top row is the shown screen's heading, over the conversation
                // and the panel alike, its title on the column.
                DetailHeading(
                    column: ConversationColumn(leading: CGFloat(layout.leading), width: CGFloat(layout.width)),
                    conversationArea: CGFloat(layout.area),
                    sidebarShown: sidebarShown
                ) {
                    arrangement(layout, geometry)
                }
            #else
                arrangement(layout, geometry)
            #endif
        }
        // Around the column and the panel: the same canvas as the conversation's.
        .background(GridBackground())
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: { place in
            detail = Double(place.width)
            // Under an iPad's navigation bar.
            if actions.reviewPanelTop != place.minY { actions.reviewPanelTop = place.minY }
        }
        // Both widths as they are together: a window being resized changes one and then the other.
        .onChange(of: PanelRoom(self), initial: true) { measureReviewPanel() }
        #if os(iOS)
            .modalDismissal(isPresented: actions.contextShown && session != nil, id: actions.widgetsModal) { close() }
            // No panel to show (the session stopped, or its screen is a centered one): it's away, so it doesn't come
            // back open when the session goes live.
            .onChange(of: session == nil) { _, none in
                if none { actions.contextShown = false }
            }
        #endif
    }

    /// The conversation and its panel, side by side.
    @ViewBuilder private func arrangement(_ layout: ConversationLayout, _ geometry: GeometryProxy) -> some View {
        // One place for the conversation whatever the arrangement: in two branches it would be two views, and
        // the panel showing or hiding (a resize, the sidebar collapsing) would rebuild it, losing its scroll
        // position, its box's focus and draft.
        HStack(alignment: .top, spacing: 0) {
            content()
                .environment(
                    \.conversationColumn,
                    ConversationColumn(leading: CGFloat(layout.leading), width: CGFloat(layout.width))
                )
                .frame(width: CGFloat(layout.area))
                .laidOutBeforeSliding()
                .focusArea(.prompt, outlined: false)
            switch (session, layout.panel) {
            case (let session?, .docked):
                SessionWidgetsView(store: store, session: session)
                    .frame(width: theme.length("layout.panel.width"))
                    .focusArea(
                        .widgets, isEnabled: !actions.widgets(of: session).isEmpty, outlined: false
                    )
                    .transition(.opacity)
            case (nil, _), (.some, .hidden):
                EmptyView()
            }
            Spacer(minLength: 0)
        }
        .slides(at: CGFloat(layout.leading))
        #if os(iOS)
            // A leftward swipe anywhere over the conversation pulls the panel in, as a rightward one anywhere goes
            // back to the list.
            .gesture(
                pull(width: panelWidth(in: geometry.size.width), isEnabled: session != nil && !actions.contextShown)
            )
            .overlay {
                if let session {
                    sliding(session, width: panelWidth(in: geometry.size.width))
                }
            }
        #endif
    }

    /// What the Review Panel's room follows from.
    private struct PanelRoom: Equatable {
        let detail: Double
        let window: Double
        let maxWidth: Double
        let hasWidgets: Bool
        let chosen: PreviewPanelSplit.Chosen?
        let sidebarShown: Bool
        /// The Inspector takes the sidebar's room for as long as it's open.
        let inspects: Bool

        @MainActor init(_ layout: SessionLayout) {
            detail = layout.detail
            window = Double(layout.windowWidth)
            maxWidth = layout.maxWidth
            hasWidgets = layout.session != nil
            chosen = layout.actions.chosenSplit
            sidebarShown = layout.sidebarShown
            inspects = layout.actions.inspector != nil
        }
    }

    /// How the conversation and the Review Panel share the detail, or that the panel doesn't fit beside it.
    private func measureReviewPanel() {
        let window = Double(windowWidth)
        guard window > 0, detail > 0, actions.inspector == nil else { return }
        let beside = max(window - detail, 0)
        #if os(macOS)
            let atRest = sidebarShown ? beside >= Double(SidebarWidth.least) : beside < 1
        #else
            let atRest = true
        #endif
        if atRest { sidebar = beside }
        let split: PreviewPanelSplit? =
            switch store.device {
            case .iphone: nil
            case .mac, .ipad:
                PreviewPanelSplit(
                    in: window - sidebar - panelLeading,
                    own: closed(detail: window - sidebar, window: window).width, most: maxWidth,
                    chosen: actions.chosenSplit)
            }
        actions.roomMeasured(split)
    }

    /// From the sidebar to the conversation beside the Review Panel: with the column's own inset, as much as there is between
    /// the conversation and the widgets (`SessionWidgetsView`).
    private var panelLeading: Double { Double(theme.space.xs) }

    /// Where the column and the widgets go without the Review Panel beside them.
    private func closed(detail: Double, window: Double) -> ConversationLayout {
        #if os(macOS)
            let panel: ConversationLayout.PanelRequest =
                session == nil
                ? .none
                : .docked(
                    width: Double(theme.length("layout.panel.width")),
                    minColumn: Double(theme.length("layout.column.min.width")))
        #else
            let panel = ConversationLayout.PanelRequest.none
        #endif
        return ConversationLayout(
            detailMinX: window - detail, detailWidth: detail, windowWidth: window, maxWidth: maxWidth, panel: panel)
    }

    /// Where the column and the panel go: the detail's place in the window decides where the window's center is.
    ///
    /// Its place comes from sizes, never its position: the detail always ends at the window's trailing edge, so it
    /// starts the window's width less its own in. A position moves during a navigation transition (the back swipe
    /// slides the detail right): read live, the column narrowed with every point of a slow swipe, its text re-wrapped,
    /// and the conversation jumped under the finger.
    private func layout(_ geometry: GeometryProxy) -> ConversationLayout {
        let detail = Double(geometry.size.width)
        // Before the window is measured: the detail as the window.
        let window = max(Double(windowWidth), detail)
        if actions.reviewPanel != nil, !actions.reviewPanelCovers, let split = actions.reviewPanelBeside {
            return ConversationLayout(beside: split, leading: panelLeading)
        }
        return closed(detail: detail, window: window)
    }

    // MARK: Touch

    #if os(iOS)
        /// Never the whole screen: the conversation shows at its edge, to tap back to.
        private func panelWidth(in available: CGFloat) -> CGFloat {
            min(theme.length("layout.panel.width"), available * 0.85)
        }

        @ViewBuilder
        private func sliding(_ session: SessionKey, width: CGFloat) -> some View {
            let visible = dragged ?? (actions.contextShown ? width : 0)
            ZStack(alignment: .trailing) {
                theme.scrim
                    .opacity(width > 0 ? visible / width : 0)
                    .ignoresSafeArea()
                    .onTapGesture { close() }
                    .allowsHitTesting(visible > 0)
                HStack(spacing: 0) {
                    PitonDivider(axis: .vertical)
                    SessionWidgetsView(store: store, session: session)
                        .padding(.leading, theme.space.l)
                        .background(theme.base)
                }
                .frame(width: width)
                .offset(x: width - visible)
                .allowsHitTesting(visible > 0)
                .accessibilityHidden(visible == 0)
            }
            // A rightward swipe anywhere, on the panel or the scrim, puts it away.
            .gesture(push(width: width, isEnabled: actions.contextShown))
        }

        /// Leftwards: the panel follows the finger; let go past half (or flicked), it opens.
        private func pull(width: CGFloat, isEnabled: Bool) -> PanelSwipe {
            PanelSwipe(direction: .leftward, isEnabled: isEnabled) { moved in
                dragged = min(moved, width)
            } ended: { carried in
                settle(open: carried > width / 2)
            }
        }

        /// Rightwards: it follows the finger; let go past half (or flicked), it closes.
        private func push(width: CGFloat, isEnabled: Bool) -> PanelSwipe {
            PanelSwipe(direction: .rightward, isEnabled: isEnabled) { moved in
                dragged = width - min(moved, width)
            } ended: { carried in
                settle(open: carried < width / 2)
            }
        }

        private func settle(open: Bool) {
            withAnimation(.easeOut(duration: 0.2)) {
                actions.contextShown = open
                dragged = nil
            }
        }

        private func close() { settle(open: false) }
    #endif
}

/// The conversation column the views in a `SessionLayout` keep to, in the conversation's area.
struct ConversationColumn: Equatable {
    /// From the area's leading edge to the column's.
    var leading: CGFloat
    /// The column's width.
    var width: CGFloat

    /// Outside a `SessionLayout`: the whole width.
    static let unbounded = ConversationColumn(leading: 0, width: .infinity)
}

extension EnvironmentValues {
    @Entry var conversationColumn = ConversationColumn.unbounded
    /// The window's width, measured at the root (`RootView`); 0 until it is.
    @Entry var windowWidth: CGFloat = 0
}

extension View {
    /// Keeps this to the conversation column: its leading edge where the column starts in the space it gets, at most
    /// the column's width. The conversation's content and the prompt box both use it, so they line up.
    func inConversationColumn() -> some View { modifier(InConversationColumn()) }
}

private struct InConversationColumn: ViewModifier {
    @Environment(\.conversationColumn) private var column

    func body(content: Content) -> some View {
        content
            .frame(maxWidth: column.width)
            .padding(.leading, column.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}
