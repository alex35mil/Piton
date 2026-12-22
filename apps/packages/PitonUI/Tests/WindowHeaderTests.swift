#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// The Mac's top row: it drags and zooms the window, and its buttons act on the click.
    @MainActor
    @Suite(.serialized)
    struct WindowHeaderTests {
        @Observable final class Clicks {
            @ObservationIgnored var at: ContinuousClock.Instant?
        }

        private func click(_ window: NSWindow, at point: NSPoint) {
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                let event = NSEvent.mouseEvent(
                    with: type, location: point, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                    pressure: type == .leftMouseDown ? 1 : 0)!
                window.sendEvent(event)
            }
        }

        /// How long after the click the button in `view` acts.
        private func delay(_ view: some View, _ clicks: Clicks) async -> Duration? {
            let host = NSHostingView(rootView: AnyView(view))
            host.frame = CGRect(x: 0, y: 0, width: 300, height: 52)
            let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            // Ordered in, so it takes clicks, but outside every screen and clear: nothing shows.
            window.alphaValue = 0
            window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
            window.orderBack(nil)
            defer { window.orderOut(nil) }
            for _ in 0..<10 {
                host.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
            let start = ContinuousClock.now
            click(window, at: NSPoint(x: 150, y: 26))
            for _ in 0..<200 where clicks.at == nil { try? await Task.sleep(for: .milliseconds(5)) }
            return clicks.at.map { start.duration(to: $0) }
        }

        private func button(_ clicks: Clicks) -> some View {
            Button {
                clicks.at = .now
            } label: {
                Color.red.frame(width: 300, height: 52)
            }
            .buttonStyle(.plain)
        }

        /// A page's back button and the sidebar's toggle are in the row: the row's double click to zoom must not hold
        /// their clicks back for the double-click interval (0.35 s).
        @Test func aButtonInTheRowActsAtOnce() async throws {
            let clicks = Clicks()
            let delay = try #require(await delay(WindowHeader { button(clicks) }, clicks))
            #expect(delay < .milliseconds(200), "\(delay)")
        }

        @Test func twoQuickClicksAreADoubleClick() {
            var clicks = DoubleClick()
            let start = ContinuousClock.now
            // The third starts over, and the fourth comes too late for it.
            let double = [0, 200, 300, 900].map {
                clicks.click(at: start + .milliseconds($0), within: .milliseconds(500))
            }
            #expect(double == [false, true, false, false])
        }
    }
#endif
