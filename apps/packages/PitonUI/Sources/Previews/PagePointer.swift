import SwiftUI
import WebKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// What the pointer does over a page while the user chooses a part of it, in the page's view.
enum PagePointing: Sendable, Equatable {
    /// Over a point, or off the page. Never by touch.
    case over(CGPoint?)
    /// A click or a tap.
    case chose(CGPoint)
}

/// Lies over a page while the user chooses a part of it: clicks and taps choose, and never reach the page. The page still
/// scrolls under it.
#if os(macOS)
    final class PagePointerView: NSView {
        private weak var page: WKWebView?
        private let pointing: @MainActor (PagePointing) -> Void

        init(over page: WKWebView, _ pointing: @escaping @MainActor (PagePointing) -> Void) {
            self.page = page
            self.pointing = pointing
            super.init(frame: page.frame)
            autoresizingMask = [.width, .height]
        }

        @available(*, unavailable) required init?(coder: NSCoder) { nil }

        override var isFlipped: Bool { true }
        // The panel's bar drags the window; this doesn't.
        override var mouseDownCanMoveWindow: Bool { false }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            trackingAreas.forEach(removeTrackingArea)
            addTrackingArea(
                NSTrackingArea(
                    rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                    owner: self))
        }

        override func resetCursorRects() { addCursorRect(bounds, cursor: .crosshair) }

        private func point(_ event: NSEvent) -> CGPoint { convert(event.locationInWindow, from: nil) }

        override func mouseMoved(with event: NSEvent) { pointing(.over(point(event))) }
        override func mouseExited(with event: NSEvent) { pointing(.over(nil)) }
        // Its down is taken too: the page never sees half a click.
        override func mouseDown(with event: NSEvent) {}
        override func mouseUp(with event: NSEvent) {
            let point = point(event)
            if bounds.contains(point) { pointing(.chose(point)) }
        }
        override func scrollWheel(with event: NSEvent) {
            page?.scrollWheel(with: event)
            // Another part is under the pointer now.
            pointing(.over(point(event)))
        }
    }
#else
    final class PagePointerView: UIView {
        private weak var page: WKWebView?
        private let pointing: @MainActor (PagePointing) -> Void

        init(over page: WKWebView, _ pointing: @escaping @MainActor (PagePointing) -> Void) {
            self.page = page
            self.pointing = pointing
            super.init(frame: page.frame)
            autoresizingMask = [.flexibleWidth, .flexibleHeight]
            addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
            addGestureRecognizer(UIHoverGestureRecognizer(target: self, action: #selector(hovered)))
            // The page's own scrolling, moved here while this takes its touches.
            addGestureRecognizer(page.scrollView.panGestureRecognizer)
        }

        @available(*, unavailable) required init?(coder: NSCoder) { nil }

        /// Takes itself off the page, which scrolls by itself again.
        override func removeFromSuperview() {
            if let page { page.scrollView.addGestureRecognizer(page.scrollView.panGestureRecognizer) }
            super.removeFromSuperview()
        }

        @objc private func tapped(_ tap: UITapGestureRecognizer) { pointing(.chose(tap.location(in: self))) }

        @objc private func hovered(_ hover: UIHoverGestureRecognizer) {
            switch hover.state {
            case .began, .changed: pointing(.over(hover.location(in: self)))
            case .ended, .cancelled, .failed: pointing(.over(nil))
            case .possible: break
            @unknown default: break
            }
        }
    }
#endif
