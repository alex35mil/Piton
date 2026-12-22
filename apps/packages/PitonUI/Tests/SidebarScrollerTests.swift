#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// The sidebar's scroller over a real SwiftUI scroll view, as the session list has it, in a window never shown.
    @MainActor
    struct SidebarScrollerTests {
        private struct Rows: View {
            let scroller: SidebarScroller

            var body: some View {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(0..<100) { Text("Row \($0)").frame(height: 20) }
                    }
                }
                .contentMargins(.bottom, 16, for: .scrollContent)
                .background(SidebarAnchor(scroller: scroller))
            }
        }

        private func window(_ scroller: SidebarScroller) -> NSWindow {
            let window = NSWindow(
                contentRect: CGRect(x: 0, y: 0, width: 300, height: 400), styleMask: [.borderless], backing: .buffered,
                defer: false)
            window.isReleasedWhenClosed = false
            // Another scroll view beside it, as the conversation is.
            window.contentView = NSHostingView(
                rootView: HStack(spacing: 0) {
                    Rows(scroller: scroller).frame(width: 150)
                    ScrollView { Color.clear.frame(height: 3000) }
                }.frame(width: 300, height: 400))
            window.contentView?.layoutSubtreeIfNeeded()
            return window
        }

        private func frames(_ scroller: SidebarScroller) {
            for _ in 0..<120 { scroller.glider.frame(elapsed: 1 / 60) }
        }

        /// It moves the list by the conversation's lines.
        @Test func itScrollsTheListByLines() throws {
            let scroller = SidebarScroller(reducesMotion: { false })
            #expect(!scroller.canScroll, "no list on screen")
            let window = window(scroller)
            #expect(scroller.canScroll)
            let list = try #require(scroller.glideView as? NSScrollView)
            #expect(list.frame.width <= 150, "the list's, not the one beside it")
            let line = scroller.line
            #expect(line > 10)
            scroller.scroll(lines: 15)
            scroller.scroll(lines: 15)
            #expect(scroller.glideOffset < line * 30)
            frames(scroller)
            #expect(abs(scroller.glideOffset - line * 30) < 1)
            scroller.scroll(lines: -15)
            frames(scroller)
            #expect(abs(scroller.glideOffset - line * 15) < 1)
            window.close()
        }

        /// It stops at the list's ends, the room after the last row included.
        @Test func itStopsAtTheEnds() throws {
            let scroller = SidebarScroller(reducesMotion: { false })
            let window = window(scroller)
            for _ in 0..<20 { scroller.scroll(lines: 15) }
            frames(scroller)
            #expect(abs(scroller.glideOffset - (2000 + 16 - 400)) < 1, "\(scroller.glideOffset)")
            for _ in 0..<20 { scroller.scroll(lines: -15) }
            frames(scroller)
            #expect(abs(scroller.glideOffset) < 1)
            window.close()
        }

        /// The user's own scroll ends a glide.
        @Test func theUsersScrollTakesOver() throws {
            let scroller = SidebarScroller(reducesMotion: { false })
            let window = window(scroller)
            scroller.scroll(lines: 15)
            NotificationCenter.default.post(
                name: NSScrollView.didLiveScrollNotification, object: scroller.glideView)
            #expect(scroller.glider.distanceLeft == 0)
            window.close()
        }
    }
#endif
