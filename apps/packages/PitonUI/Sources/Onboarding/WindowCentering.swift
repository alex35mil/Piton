#if os(macOS)
    import AppKit
    import SwiftUI

    /// Keeps the window it's in at the visual center of its screen as its content takes its size, until the user does
    /// something in the window or moves it. That's above the geometric one, where a window looks low: a quarter of the free
    /// height is over it, as `NSWindow.center()` leaves. From then on the window's top stays where it is, so what's under the pointer doesn't
    /// move, and it only moves up when it would reach past the screen's foot.
    ///
    /// The system places a window once, by its size at that moment: one that grows as its content is measured, or as a
    /// check lands, ends up off center.
    struct WindowCentering: NSViewRepresentable {
        func makeNSView(context: Context) -> Placer { Placer() }
        func updateNSView(_ view: Placer, context: Context) {}
        static func dismantleNSView(_ view: Placer, coordinator: ()) { view.stop() }

        /// Where a window of `size`, whose top left is `topLeft`, goes on a screen's `visible` part.
        static func origin(of size: CGSize, topLeft: CGPoint, on visible: CGRect, centered: Bool) -> CGPoint {
            guard centered else {
                return CGPoint(x: topLeft.x, y: max(topLeft.y - size.height, visible.minY))
            }
            let free = visible.height - size.height
            return CGPoint(
                x: (visible.midX - size.width / 2).rounded(),
                y: (visible.maxY - free / 4 - size.height).rounded())
        }

        final class Placer: NSView {
            private var observers: [NSObjectProtocol] = []
            private var input: Any?
            private var centered = true
            /// The window's top left and size after it was last placed.
            private var topLeft = CGPoint.zero
            private var size = CGSize.zero

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                stop()
                guard let window else { return }
                centered = true
                place()
                observers = [NSWindow.didResizeNotification, NSWindow.didBecomeKeyNotification].map { name in
                    NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) {
                        [weak self] _ in
                        MainActor.assumeIsolated { self?.place() }
                    }
                }
                observers.append(
                    NotificationCenter.default.addObserver(
                        forName: NSWindow.didMoveNotification, object: window, queue: .main
                    ) { [weak self] _ in
                        MainActor.assumeIsolated { self?.moved() }
                    })
                // A click, a key, or a drag of the window is the user's.
                input = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .keyDown]) { [weak self] event in
                    MainActor.assumeIsolated { self?.used(event.window) }
                    return event
                }
            }

            func stop() {
                observers.forEach(NotificationCenter.default.removeObserver)
                observers = []
                if let input { NSEvent.removeMonitor(input) }
                input = nil
            }

            private func used(_ window: NSWindow?) {
                guard let window, window === self.window else { return }
                centered = false
                remember(window)
            }

            /// Dragged: it stays where the user leaves it. A move that comes with another size is the resize's.
            private func moved() {
                guard let window, !centered, window.frame.size == size else { return }
                remember(window)
            }

            private func remember(_ window: NSWindow) {
                topLeft = CGPoint(x: window.frame.minX, y: window.frame.maxY)
                size = window.frame.size
            }

            private func place() {
                guard let window, let visible = (window.screen ?? .main)?.visibleFrame else { return }
                let origin = WindowCentering.origin(
                    of: window.frame.size, topLeft: topLeft, on: visible, centered: centered)
                if window.frame.origin != origin { window.setFrameOrigin(origin) }
                remember(window)
            }
        }
    }
#endif
