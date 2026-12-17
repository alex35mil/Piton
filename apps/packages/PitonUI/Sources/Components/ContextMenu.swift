import SwiftUI

#if os(macOS)
    import AppKit
#endif

extension View {
    /// A right-click (or a Control-click) on the view opens `entries` in Piton's menu (`PitonMenuList`, the window's menu)
    /// at the pointer, instead of the system's context menu. An entry closes the menu and runs. No entries: no menu, and
    /// the click goes on. Only on the Mac: touch reaches the same entries through the view's own menu button.
    func pitonContextMenu(_ entries: [MenuEntry]) -> some View {
        #if os(macOS)
            modifier(ContextMenu(entries: entries))
        #else
            self
        #endif
    }
}

#if os(macOS)
    private struct ContextMenu: ViewModifier {
        let entries: [MenuEntry]
        @State private var frame: CGRect = .zero
        @Environment(ActionHandler.self) private var actions
        @Environment(\.inModal) private var inModal

        func body(content: Content) -> some View {
            content
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: {
                    frame = $0
                }
                // Over the content: only a view on top of it (the prompt box over the conversation) wins the hit test.
                .overlay {
                    ContextClickMonitor(active: !entries.isEmpty && front, open: open)
                }
        }

        /// Whether the view is in front: no menu, modal, or Inspector over it.
        private var front: Bool { actions.menu == nil && actions.isFront(inModal) && actions.inspector == nil }

        /// Opens the menu with its corner at `point` (in the view, from its top-leading corner).
        private func open(at point: CGPoint) {
            let anchor = CGRect(x: frame.minX + point.x, y: frame.minY + point.y, width: 0, height: 0)
            let list = PitonMenuList(entries: entries, width: .actions, close: { actions.menu = nil })
            actions.menu = WindowMenu(anchor: anchor, side: .below, content: AnyView(list))
        }
    }

    /// The window's mouse-downs, seen before its views (a local event monitor, as the prompt box's key monitors are):
    /// a context click on this view where it's the frontmost view under the pointer, while `active`, opens the menu and
    /// goes no further. Every other event goes on untouched, so the content keeps its clicks, selection, and scrolling,
    /// and what's drawn over it (the prompt box) keeps its own context clicks.
    struct ContextClickMonitor: NSViewRepresentable {
        let active: Bool
        let open: (CGPoint) -> Void

        func makeNSView(context: Context) -> MonitorView {
            let view = MonitorView()
            update(view)
            return view
        }

        func updateNSView(_ view: MonitorView, context: Context) { update(view) }

        private func update(_ view: MonitorView) {
            view.active = active
            view.open = open
        }

        /// Whether a mouse-down opens a context menu: a right-click, or a click with Control held (the Mac's other right
        /// click), with no other modifier.
        static func isContextClick(_ type: NSEvent.EventType, modifiers: NSEvent.ModifierFlags) -> Bool {
            switch type {
            case .rightMouseDown: true
            case .leftMouseDown: modifiers.intersection(.deviceIndependentFlagsMask) == .control
            default: false
            }
        }

        final class MonitorView: NSView {
            var active = false
            var open: (CGPoint) -> Void = { _ in }
            private var monitor: Any?
            /// While it asks the window what's under the pointer: only then does it answer the hit test.
            private var probing = false

            // From the top: the point it hands over is in SwiftUI's orientation.
            override var isFlipped: Bool { true }

            /// It never takes a click itself: it answers only its own probe.
            override func hitTest(_ point: NSPoint) -> NSView? {
                probing && frame.contains(point) ? self : nil
            }

            /// Where `event` is a context click on this view (from its top-leading corner): in its window, inside its
            /// visible area, and with nothing drawn over it there.
            func takes(_ event: NSEvent) -> CGPoint? {
                guard active, let window, event.window === window,
                    ContextClickMonitor.isContextClick(event.type, modifiers: event.modifierFlags)
                else { return nil }
                let point = convert(event.locationInWindow, from: nil)
                guard bounds.contains(point), visibleRect.contains(point), let content = window.contentView else {
                    return nil
                }
                probing = true
                let hit = content.hitTest(
                    content.superview?.convert(event.locationInWindow, from: nil) ?? event.locationInWindow)
                probing = false
                return hit === self ? point : nil
            }

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                guard window != nil else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: [.rightMouseDown, .leftMouseDown]) {
                    [weak self] event in
                    let taken = MainActor.assumeIsolated { () -> Bool in
                        guard let self, let point = self.takes(event) else { return false }
                        self.open(point)
                        return true
                    }
                    return taken ? nil : event
                }
            }

            override func removeFromSuperview() {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                super.removeFromSuperview()
            }
        }
    }
#endif
