import SwiftUI

#if os(macOS)
    import AppKit
#endif

/// A tooltip as the window draws it (`ActionHandler.tooltip`, `.windowTooltip`): Piton's own bubble (`tooltip.*`
/// tokens: no outline, a shadow), beside the view it explains (`anchor`, in the window's space) with its pointer at it.
/// It never takes a click: the pointer and taps reach what's under it.
@MainActor
struct WindowTooltip: Identifiable {
    let id = UUID()
    let text: String
    /// Its view's frame: its source moves it when the view moves.
    var anchor: CGRect

    /// How long the pointer rests before a tooltip shows: long enough not to flash while crossing the panel.
    static let delay: Duration = .milliseconds(350)
    /// How long a tap's tooltip stays on touch.
    static let touchFor: Duration = .seconds(3)

    /// Whether `event` ends it: on the Mac a tooltip is the pointer's, so it goes once the pointer is off its view,
    /// whatever its source heard (a view that moved, was hidden, or reused doesn't hear the pointer leave).
    func ends(on event: TooltipEvent) -> Bool {
        switch event {
        case .pointer(let point): !anchor.contains(point)
        case .scrolled(let visible): visible.intersects(anchor)
        case .windowResigned: true
        }
    }
}

/// What happens in the window while a tooltip shows (`WindowTooltip.ends(on:)`).
enum TooltipEvent {
    /// The pointer is here, in the window's space: it moved, the tooltip just showed, or its source moved the anchor.
    case pointer(CGPoint)
    /// A scroll view showing this rect of the window scrolled: what's in it moved under a still pointer (a list
    /// following a writing agent), and a view that doesn't move its anchor (a conversation row's) is no longer there.
    case scrolled(visible: CGRect)
    /// The window stopped being the key window: its pointer events go elsewhere.
    case windowResigned
}

/// Where a tooltip goes beside its view, in the window: below it with its pointer up at the view, or above with the
/// pointer down when there's no room below (else the roomier side). Centered on the view, kept inside the window by a
/// margin; when that moves it sideways, the pointer still points at the view. It never overlaps the view.
struct TooltipPlacement: Equatable {
    let side: AnchorSide
    /// The bubble's top-leading corner, pointer included.
    let origin: CGPoint
    /// The pointer's tip, from the bubble's leading edge.
    let arrowX: CGFloat

    static let margin: CGFloat = 8
    /// Between the view and the pointer's tip.
    static let gap: CGFloat = 2
    static let arrow = CGSize(width: 14, height: 7)

    /// `size` is the bubble's, pointer included; `anchor` and `window` in the same space.
    init(size: CGSize, anchor: CGRect, window: CGRect, corner: CGFloat) {
        let (margin, gap) = (Self.margin, Self.gap)
        let below = window.maxY - anchor.maxY - gap - margin
        let above = anchor.minY - window.minY - gap - margin
        side =
            below >= size.height ? .below : above >= size.height ? .above : below >= above ? .below : .above
        let x = min(
            max(anchor.midX - size.width / 2, window.minX + margin),
            max(window.maxX - size.width - margin, window.minX + margin))
        let y =
            switch side {
            case .below: anchor.maxY + gap
            case .above: anchor.minY - gap - size.height
            }
        origin = CGPoint(x: x - window.minX, y: y - window.minY)
        // The pointer at the view's middle, clear of the bubble's corners.
        let inset = corner + Self.arrow.width / 2
        arrowX = min(max(anchor.midX - x, inset), max(size.width - inset, inset))
    }
}

/// What a click or a tap on a view with a tooltip does.
enum TooltipTap {
    /// Toggles the tooltip.
    case toggles
    /// A click is its container's (a widget header that switches modes): the Mac shows the tooltip on hover alone. Touch has
    /// no hover, so a tap still toggles it: the only way to read it there.
    case containerClicks
    /// A click and a tap are its container's (a link row opens): the Mac shows the tooltip on hover alone, touch never.
    case containerTaps
}

extension View {
    /// Details for a view, in a Piton tooltip: on the Mac after the pointer rests on the view briefly (much sooner than
    /// the system's) and gone when it leaves; a click, or a tap on touch, toggles it, unless `tap` gives them to the
    /// container. On touch a tooltip a tap shows hides after a few seconds. `text` nil: no tooltip.
    func pitonTooltip(_ text: String?, tap: TooltipTap = .toggles) -> some View {
        modifier(Tooltip(text: text, tap: tap))
    }
}

private struct Tooltip: ViewModifier {
    let text: String?
    let tap: TooltipTap
    @State private var frame: CGRect = .zero
    @State private var pending: Task<Void, Never>?
    @State private var shown: UUID?
    #if os(macOS)
        /// Hears a press while the pointer is over the view.
        @State private var presses: Any?
    #endif
    @Environment(ActionHandler.self) private var actions

    func body(content: Content) -> some View {
        if let text, shows {
            content
                .contentShape(Rectangle())
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: {
                    frame = $0
                    // Its tooltip follows the view (a scroll moved it): the window's watch checks the pointer again.
                    if let shown, actions.tooltip?.id == shown { actions.tooltip?.anchor = $0 }
                }
                #if os(macOS)
                    .onHover { inside in
                        pending?.cancel()
                        watchPresses(inside)
                        guard inside else { return hide() }
                        pending = Task { @MainActor in
                            try? await Task.sleep(for: WindowTooltip.delay)
                            if !Task.isCancelled { show(text) }
                        }
                    }
                #endif
                // Off where the click is the container's: its own gesture (a header's switch, a link) takes it.
                .gesture(TapGesture().onEnded { toggle(text) }, including: togglesOnTap ? .all : .subviews)
                .onDisappear {
                    pending?.cancel()
                    #if os(macOS)
                        watchPresses(false)
                    #endif
                    hide()
                }
        } else {
            content
        }
    }

    #if os(macOS)
        /// A press the view under it takes ends the tooltip, and one about to show, until the pointer comes back. Heard as
        /// it goes by: a gesture here would keep it from what it's for.
        private func watchPresses(_ watch: Bool) {
            if let presses { NSEvent.removeMonitor(presses) }
            presses = nil
            guard watch, !togglesOnTap else { return }
            presses = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) { event in
                MainActor.assumeIsolated {
                    pending?.cancel()
                    hide()
                }
                return event
            }
        }
    #endif

    /// Whether this platform shows it at all: always on the Mac (hover takes no click); on touch unless the tap is the
    /// container's.
    private var shows: Bool {
        #if os(macOS)
            true
        #else
            switch tap {
            case .toggles, .containerClicks: true
            case .containerTaps: false
            }
        #endif
    }

    /// Whether a click, or a tap on touch, toggles it rather than reaching the container.
    private var togglesOnTap: Bool {
        switch tap {
        case .toggles: true
        case .containerTaps: false
        case .containerClicks:
            #if os(macOS)
                false
            #else
                true
            #endif
        }
    }

    /// Hides its own tooltip when it shows, else shows it now (no hover delay); on touch it hides by itself later.
    private func toggle(_ text: String) {
        pending?.cancel()
        if let shown, actions.tooltip?.id == shown { return hide() }
        show(text)
        #if !os(macOS)
            pending = Task { @MainActor in
                try? await Task.sleep(for: WindowTooltip.touchFor)
                if !Task.isCancelled { hide() }
            }
        #endif
    }

    private func show(_ text: String) {
        let tooltip = WindowTooltip(text: text, anchor: frame)
        shown = tooltip.id
        actions.tooltip = tooltip
    }

    /// Only its own: another view's tooltip shown since stays.
    private func hide() {
        if let shown, actions.tooltip?.id == shown { actions.tooltip = nil }
        shown = nil
    }
}

/// A tooltip's bubble: its text wrapped at `maxWidth`, the padding all around, the pointer on `side` at `arrowX`.
struct TooltipBubble: View {
    let text: String
    let side: AnchorSide
    let arrowX: CGFloat
    @Environment(\.theme) private var theme

    static let maxWidth: CGFloat = 320

    var body: some View {
        let arrow = TooltipPlacement.arrow
        let shape = BubbleShape(corner: theme.corner(.m), arrow: arrow, arrowX: arrowX, side: side)
        CappedWidth(max: Self.maxWidth) {
            Text(text)
                .font(theme.typography.data(.caption))
                .foregroundStyle(theme.text)
                .multilineTextAlignment(.leading)
        }
        .padding(.horizontal, theme.space.s + 2)
        .padding(.vertical, theme.space.s)
        .padding(side == .below ? .top : .bottom, arrow.height)
        .background(shape.fill(theme.color("tooltip.background")))
        .compositingGroup()
        .shadow(
            color: theme.color("tooltip.shadow.color"), radius: theme.length("tooltip.shadow.radius"),
            y: theme.length("tooltip.shadow.y"))
    }
}

/// Its one subview at the width it's given, at most `max`, and as tall as it needs there: text wraps at the cap and
/// reports the size it's drawn at, so what's around it (the bubble's padding and fill) fits it. With no width given
/// (`fixedSize`), the cap is the width.
private struct CappedWidth: Layout {
    let max: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let width = min(proposal.width ?? max, max)
        return child.sizeThatFits(ProposedViewSize(width: width, height: nil))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let child = subviews.first else { return }
        child.place(
            at: bounds.origin, anchor: .topLeading,
            proposal: ProposedViewSize(width: bounds.width, height: bounds.height))
    }
}

/// The tooltip over the window beside its view (`TooltipPlacement`). Shown once measured: placed by its size, it would
/// otherwise flash at the wrong place first.
private struct WindowTooltipLayer: View {
    let tooltip: WindowTooltip
    let window: CGRect
    @State private var size: CGSize = .zero
    @Environment(\.theme) private var theme

    var body: some View {
        let placement = TooltipPlacement(
            size: size, anchor: tooltip.anchor, window: window, corner: theme.corner(.m))
        TooltipBubble(text: tooltip.text, side: placement.side, arrowX: placement.arrowX)
            .fixedSize()
            .onGeometryChange(for: CGSize.self) {
                $0.size
            } action: {
                size = $0
            }
            .offset(x: placement.origin.x, y: placement.origin.y)
            .opacity(size == .zero ? 0 : 1)
            .frame(width: window.width, height: window.height, alignment: .topLeading)
            .allowsHitTesting(false)
            .transition(.opacity)
    }
}

extension View {
    /// Draws the window's tooltip over this view (the window's root). On the Mac it also ends the tooltip once the
    /// pointer is off its view (`TooltipWatch`).
    func windowTooltip(_ tooltip: WindowTooltip?) -> some View {
        modifier(WindowTooltipOverlay(tooltip: tooltip))
    }
}

private struct WindowTooltipOverlay: ViewModifier {
    let tooltip: WindowTooltip?
    @Environment(ActionHandler.self) private var actions

    func body(content: Content) -> some View {
        content
            .overlay {
                if let tooltip {
                    GeometryReader { window in
                        WindowTooltipLayer(tooltip: tooltip, window: window.frame(in: .global))
                    }
                    .id(tooltip.id)
                    .allowsHitTesting(false)
                }
            }
            #if os(macOS)
                .background {
                    if let tooltip {
                        TooltipWatch(tooltip: tooltip) { [actions] id in
                            if actions.tooltip?.id == id { actions.tooltip = nil }
                        }
                    }
                }
            #endif
            .animation(.easeOut(duration: 0.12), value: tooltip?.id)
    }
}

#if os(macOS)
    /// Ends the window's tooltip once the pointer is off its view, whatever its source heard: the pointer moving, a
    /// scroll view under its view scrolling, the window losing key, and the tooltip showing or its anchor moving with
    /// the pointer elsewhere (a show timer that fired late). The decision is `WindowTooltip.ends(on:)`.
    private struct TooltipWatch: NSViewRepresentable {
        let tooltip: WindowTooltip
        let end: (UUID) -> Void

        func makeNSView(context: Context) -> WatchView { WatchView() }

        func updateNSView(_ view: WatchView, context: Context) {
            view.end = end
            view.watch(tooltip)
        }

        static func dismantleNSView(_ view: WatchView, coordinator: ()) { view.stop() }

        @MainActor
        final class WatchView: NSView {
            var end: (UUID) -> Void = { _ in }
            private var tooltip: WindowTooltip?

            override init(frame: NSRect) {
                super.init(frame: frame)
                // Every move over the window's content, whatever is hit-tested there: a tracking area's events go to
                // its owner, so SwiftUI's hosting view and the conversation's table don't keep them.
                addTrackingArea(
                    NSTrackingArea(
                        rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                        owner: self))
            }

            @available(*, unavailable)
            required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

            /// Clicks reach what's under it: it only watches.
            override func hitTest(_ point: NSPoint) -> NSView? { nil }

            override func mouseMoved(with event: NSEvent) { pointerMoved() }
            override func mouseEntered(with event: NSEvent) { pointerMoved() }
            override func mouseExited(with event: NSEvent) { pointerMoved() }

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                stop()
                guard let window else { return }
                let center = NotificationCenter.default
                center.addObserver(
                    self, selector: #selector(resigned), name: NSWindow.didResignKeyNotification, object: window)
                // A scroll moves what's under a still pointer without a mouse move. Clip views that post their bounds
                // changes (the conversation's) are heard.
                center.addObserver(
                    self, selector: #selector(boundsChanged), name: NSView.boundsDidChangeNotification, object: nil)
                if let tooltip { watch(tooltip) }
            }

            @objc private func resigned() { check(.windowResigned) }

            @objc private func boundsChanged(_ note: Notification) {
                guard let clip = note.object as? NSClipView, clip.window === window,
                    let visible = windowSpaceFrame(of: clip.visibleRect, in: clip)
                else { return }
                check(.scrolled(visible: visible))
            }

            /// A new tooltip, or its view moved: where's the pointer now?
            func watch(_ tooltip: WindowTooltip) {
                let changed = self.tooltip?.id != tooltip.id || self.tooltip?.anchor != tooltip.anchor
                self.tooltip = tooltip
                if changed { pointerMoved() }
            }

            func stop() { NotificationCenter.default.removeObserver(self) }

            private func pointerMoved() {
                guard let window, let content = window.contentView else { return }
                let point = content.convert(window.mouseLocationOutsideOfEventStream, from: nil)
                let top = content.isFlipped ? point.y : content.bounds.height - point.y
                check(.pointer(CGPoint(x: point.x, y: top)))
            }

            private func check(_ event: TooltipEvent) {
                guard let tooltip, tooltip.ends(on: event) else { return }
                self.tooltip = nil
                end(tooltip.id)
            }
        }
    }
#endif

extension View {
    /// A one-line text cut off with … shows `full` in a tooltip, only while it's cut. Every cut text in a panel goes
    /// through this, so they all follow one rule. `tap` as `pitonTooltip`'s: a link row's label gives its taps to the
    /// row (`.containerTaps`).
    func tooltipWhenCut(_ full: String, tap: TooltipTap = .toggles) -> some View {
        modifier(CutTextTooltip(full: full, tap: tap))
    }
}

private struct CutTextTooltip: ViewModifier {
    let full: String
    let tap: TooltipTap
    @State private var ideal: CGFloat = 0
    @State private var given: CGFloat = 0

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGFloat.self, of: \.size.width) { given = $0 }
            // The same content at its ideal width, never drawn: what it would take uncut.
            .background(
                content
                    .fixedSize(horizontal: true, vertical: false)
                    .hidden()
                    .onGeometryChange(for: CGFloat.self, of: \.size.width) { ideal = $0 }
            )
            .pitonTooltip(cut ? full : nil, tap: tap)
    }

    private var cut: Bool { ideal > given + 0.5 }
}
