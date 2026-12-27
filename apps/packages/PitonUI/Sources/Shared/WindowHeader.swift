import SwiftUI

#if os(macOS)
    import AppKit
#endif

/// The Mac's window has no title bar (`.windowStyle(.hiddenTitleBar)`): each column draws its own top row, this, at
/// one height (`height`), so the sidebar's row and the detail's line up. It drags the window and zooms it on a double
/// click, as a title bar does; its controls take their own clicks. The window's traffic lights sit centered on the row's
/// height, a margin in from the corner (`TrafficLights`): the row that's under them leaves them room (`trafficLights`),
/// and, with `toggle`, the sidebar's toggle after them (the detail's row while the sidebar is hidden).
struct WindowHeader<Content: View>: View {
    var trafficLights = false
    var toggle = false
    /// Whether it keeps what's under it apart (`space.s`): the main window's columns, which scroll right under the row.
    /// The room is the row's own, so it drags the window too.
    var roomBelow = false
    @ViewBuilder var content: () -> Content
    @Environment(\.sidebarToggle) private var sidebarToggle
    @Environment(\.theme) private var theme
    #if os(macOS)
        @State private var clicks = DoubleClick()
    #endif

    var body: some View {
        HStack(spacing: 0) {
            if trafficLights { Color.clear.frame(width: Self.trafficLightsWidth) }
            content()
        }
        // The sidebar's toggle (the detail's row while the sidebar is hidden): over the row after the traffic lights, so
        // it takes no room and what the row lays out (a heading on the conversation column) stays where it is.
        .overlay(alignment: .leading) {
            if toggle, let sidebarToggle {
                sidebarToggle.padding(.leading, Self.trafficLightsWidth)
            }
        }
        .frame(height: Self.height)
        .padding(.bottom, roomBelow ? theme.space.s : 0)
        .frame(maxWidth: .infinity)
        // Its controls take clicks, never keyboard focus: the window opened with the sidebar's toggle focused (a ring
        // around it). Each has its key (New Session's, the sidebar's) or the menu its glyph opens.
        .focusable(false)
        .focusEffectDisabled()
        .contentShape(Rectangle())
        #if os(macOS)
            .gesture(WindowDragGesture())
            .allowsWindowActivationEvents(true)
            // Not a tap of two (`count: 2`): with one around it, a button's click waits out the double-click interval, a
            // third of a second, to see whether a second click comes.
            .onTapGesture {
                if clicks.click(at: .now, within: .seconds(NSEvent.doubleClickInterval)) {
                    NSApp.keyWindow?.performZoom(nil)
                }
            }
        #endif
    }

    /// The row's height, every column's: the traffic lights centered in it, with room for a heading's two lines.
    static var height: CGFloat { 52 }
    /// The traffic lights' margin from the window's edge (`TrafficLights` places them there).
    static var trafficLightsLeading: CGFloat { 18 }
    /// The traffic lights' room: their margin from the window's edge, the three buttons, and a gap after them.
    static var trafficLightsWidth: CGFloat { trafficLightsLeading + 3 * 14 + 2 * 6 + 14 }
}

/// Tells a double click from single ones as they come.
struct DoubleClick {
    private var first: ContinuousClock.Instant?

    /// A click at `time`; whether it's the second of a double click. A third starts over.
    mutating func click(at time: ContinuousClock.Instant, within interval: Duration) -> Bool {
        if let first, first.duration(to: time) <= interval {
            self.first = nil
            return true
        }
        first = time
        return false
    }
}

extension EnvironmentValues {
    /// Whether the window's sidebar is shown (the Mac): the detail's top row leaves the traffic lights room when it isn't.
    @Entry var sidebarShown = true
    /// The sidebar's toggle, for the detail's top row to show while the sidebar is hidden.
    @Entry var sidebarToggle: AnyView?
}

#if os(macOS)
    /// Places the window's traffic lights on the top row (`WindowHeader`): with no title bar they sit at the very corner.
    /// Each button is moved to `leading` from the window's edge, its center on the row's middle. The window lays them out
    /// again whenever its title bar does (a resize, the sidebar collapsing, a window becoming key): the buttons' frames
    /// are watched, and placed again after every change the window makes, and once more in the layout pass that follows
    /// (the title bar refuses a move of the button it's still moving: the zoom button, last, stayed at the corner). Attach it to the window's root, so it stays
    /// whatever column is shown.
    struct TrafficLights: NSViewRepresentable {
        func makeNSView(context: Context) -> Placer { Placer() }
        func updateNSView(_ view: Placer, context: Context) { view.place() }

        final class Placer: NSView {
            private var observers: [NSObjectProtocol] = []
            /// Set while placing: the frame changes it makes aren't the window's.
            private var placing = false

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                observers.forEach(NotificationCenter.default.removeObserver)
                observers = []
                guard let window else { return }
                // `didUpdate` follows every pass of the window's event loop: a button the title bar moved back without a
                // frame notification (the zoom button, while the sidebar is hidden) is placed again before it's drawn.
                let names: [Notification.Name] = [
                    NSWindow.didResizeNotification, NSWindow.didEndLiveResizeNotification,
                    NSWindow.didExitFullScreenNotification, NSWindow.didBecomeKeyNotification,
                    NSWindow.didResignKeyNotification, NSWindow.didDeminiaturizeNotification,
                    NSWindow.didUpdateNotification,
                ]
                observers = names.map { name in
                    NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) {
                        [weak self] _ in
                        MainActor.assumeIsolated { self?.place() }
                    }
                }
                // The buttons themselves: the window moves them back whenever its title bar lays out.
                for type in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
                    guard let button = window.standardWindowButton(type) else { continue }
                    button.postsFrameChangedNotifications = true
                    observers.append(
                        NotificationCenter.default.addObserver(
                            forName: NSView.frameDidChangeNotification, object: button, queue: .main
                        ) { [weak self] _ in
                            MainActor.assumeIsolated {
                                guard let self, !self.placing else { return }
                                // Before the window draws: the title bar moves the buttons back one after another, and a
                                // button moved while its own change is still being made goes back (the last one, the
                                // zoom button, showed at the corner for a frame). A layout pass runs before drawing,
                                // after the title bar is done; placed later, every button showed a frame at the corner.
                                self.place()
                                self.needsLayout = true
                            }
                        })
                }
                place()
            }

            override func layout() {
                super.layout()
                place()
            }

            func place() {
                guard let window else { return }
                placing = true
                defer { placing = false }
                let buttons: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]
                // In the window's coordinates (origin bottom-left): the row's middle, from the window's top. Each button is
                // placed by converting that point into its own superview, so a superview's height or flip that changes
                // mid-layout (the title bar's, while the sidebar animates) can't put one button apart from the others.
                let middle = window.frame.height - WindowHeader<EmptyView>.height / 2
                var x = WindowHeader<EmptyView>.trafficLightsLeading
                for type in buttons {
                    guard let button = window.standardWindowButton(type), let superview = button.superview else {
                        continue
                    }
                    let size = button.frame.size
                    let center = superview.convert(NSPoint(x: x + size.width / 2, y: middle), from: nil)
                    let origin = NSPoint(x: center.x - size.width / 2, y: center.y - size.height / 2)
                    if button.frame.origin != origin { button.setFrameOrigin(origin) }
                    x += size.width + 6
                }
            }
        }
    }
#endif
