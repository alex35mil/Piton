#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// The heading's "…" on the Mac, in a window whose top row is under the (hidden) title bar, as the app's is.
    @MainActor
    @Suite(.serialized)
    struct HeadingMenuTests {
        /// The heading's row over an empty detail, and the window's menu layer over both.
        private struct Screen: View {
            let actions: ActionHandler
            let target: SessionMenuTarget

            var body: some View {
                VStack(spacing: 0) {
                    WindowHeader { SessionHeading(project: "app", title: "Fix login", target: target) }
                    Color.clear
                }
                .ignoresSafeArea(.container, edges: .top)
                .windowMenu(actions.menu) { actions.menu = nil }
                .environment(actions)
                // The test's window isn't active, and SwiftUI drops taps in one that isn't.
                .allowsWindowActivationEvents(true)
            }
        }

        /// The smallest window the app allows.
        private static let size = CGSize(width: 720, height: 480)
        /// The "…", at the row's trailing end.
        private static let button = CGPoint(x: size.width - 28, y: WindowHeader<EmptyView>.height / 2)

        private func settle(_ view: NSView) async {
            for _ in 0..<10 {
                view.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        /// Runs `body` with the screen in a window with a hidden title bar.
        private func withWindow(
            _ actions: ActionHandler, _ target: SessionMenuTarget, _ body: (NSWindow, NSView) async throws -> Void
        ) async throws {
            let host = NSHostingView(rootView: Screen(actions: actions, target: target))
            let window = NSWindow(
                contentRect: CGRect(origin: .zero, size: Self.size), styleMask: [.titled, .fullSizeContentView],
                backing: .buffered, defer: false)
            window.titlebarAppearsTransparent = true
            window.titleVisibility = .hidden
            window.isReleasedWhenClosed = false
            window.contentView = host
            window.setContentSize(Self.size)
            // Ordered in, so it takes clicks, but outside every screen and clear: nothing shows.
            window.alphaValue = 0
            window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
            window.orderBack(nil)
            defer { window.orderOut(nil) }
            await settle(host)
            #expect(host.safeAreaInsets.top > 0, "the title bar's safe area, over the row")
            try await body(window, host)
        }

        /// A click at a point given from the window's top-leading corner, as SwiftUI's frames are.
        private func click(_ window: NSWindow, at point: CGPoint) {
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                let event = NSEvent.mouseEvent(
                    with: type, location: NSPoint(x: point.x, y: window.frame.height - point.y), modifierFlags: [],
                    timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                    eventNumber: 0, clickCount: 1, pressure: type == .leftMouseDown ? 1 : 0)!
                window.sendEvent(event)
            }
        }

        /// Clicks on the "…" open the menu and close it in turn, and one on the title beside it closes it too: the row is
        /// as much outside the menu as the rest of the window.
        @Test func aClickOnTheRowClosesTheMenu() async throws {
            let actions = handler()
            let session = try liveSession(.idle)
            actions.store.sessions = [session]
            try await withWindow(actions, .session(session.key)) { window, host in
                click(window, at: Self.button)
                await settle(host)
                let anchor = try #require(actions.menu).anchor
                // Its top half, in the title bar's safe area, and its lower one.
                for y in [anchor.minY + 4, anchor.maxY - 4] {
                    click(window, at: CGPoint(x: anchor.midX, y: y))
                    await settle(host)
                    #expect(actions.menu == nil, "a second click at \(y) closes it")
                    click(window, at: CGPoint(x: anchor.midX, y: y))
                    await settle(host)
                    #expect(actions.menu != nil, "a third at \(y) opens it")
                }
                click(window, at: CGPoint(x: 100, y: 10))
                await settle(host)
                #expect(actions.menu == nil, "a click on the row's title")
            }
        }

        /// Every entry of the longest menu, an Epic's chat's in its worker, shows without scrolling.
        @Test func theLongestMenuShowsWhole() async throws {
            let actions = handler()
            let epic = ChatSubject.parent(
                .at("/p/app"), item: SessionItem(id: "github:o/r#12", reference: "#12", title: "Epic"))
            actions.store.chats = [
                ChatEntry(chat: 2, subject: epic, name: "Epic", session: try liveSession(.idle))
            ]
            actions.selected = .chat(2)
            try await withWindow(actions, .chat(2)) { window, host in
                click(window, at: Self.button)
                await settle(host)
                #expect(actions.menu != nil)
                let scroll = try #require(scrollView(host))
                let content = try #require(scroll.documentView)
                #expect(content.frame.height > 200, "its entries are laid out")
                #expect(
                    content.frame.height <= scroll.contentView.bounds.height + 0.5,
                    "\(content.frame.height) in \(scroll.contentView.bounds.height)")
            }
        }

        private func scrollView(_ view: NSView) -> NSScrollView? {
            if let scroll = view as? NSScrollView { return scroll }
            for child in view.subviews {
                if let scroll = scrollView(child) { return scroll }
            }
            return nil
        }
    }
#endif
