#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A scroller over a real SwiftUI scroll view, as the session list has it, in a window never shown.
    @MainActor
    struct KeyScrollerTests {
        private struct Rows: View {
            let scroller: KeyScroller

            var body: some View {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(0..<100) { Text("Row \($0)").frame(height: 20) }
                    }
                }
                .contentMargins(.bottom, 16, for: .scrollContent)
                .background(KeyScrollAnchor(scroller: scroller))
            }
        }

        private func window(_ scroller: KeyScroller) -> NSWindow {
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

        private func frames(_ scroller: KeyScroller) {
            for _ in 0..<120 { scroller.glider.frame(elapsed: 1 / 60) }
        }

        /// It moves the list by the conversation's lines.
        @Test func itScrollsTheListByLines() throws {
            let scroller = KeyScroller(reducesMotion: { false })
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
            let scroller = KeyScroller(reducesMotion: { false })
            let window = window(scroller)
            for _ in 0..<20 { scroller.scroll(lines: 15) }
            frames(scroller)
            #expect(abs(scroller.glideOffset - (2000 + 16 - 400)) < 1, "\(scroller.glideOffset)")
            for _ in 0..<20 { scroller.scroll(lines: -15) }
            frames(scroller)
            #expect(abs(scroller.glideOffset) < 1)
            window.close()
        }

        /// One page at a time, as the Inspector's file and diff are.
        private struct Pages: View {
            let scroller: KeyScroller
            let pages: [Int]

            var body: some View {
                ZStack {
                    ForEach(pages, id: \.self) { _ in
                        ScrollView { Color.clear.frame(height: 3000) }
                            .background(KeyScrollAnchor(scroller: scroller))
                    }
                }
                .frame(width: 300, height: 400)
            }
        }

        private func pages(_ scroller: KeyScroller) -> (NSWindow, NSHostingView<Pages>) {
            let window = NSWindow(
                contentRect: CGRect(x: 0, y: 0, width: 300, height: 400), styleMask: [.borderless], backing: .buffered,
                defer: false)
            window.isReleasedWhenClosed = false
            let host = NSHostingView(rootView: Pages(scroller: scroller, pages: [0]))
            window.contentView = host
            host.layoutSubtreeIfNeeded()
            return (window, host)
        }

        /// Another page shown while the last one still glides: the keys scroll the new one, from its top.
        @Test func anotherPageMidGlideScrolls() async throws {
            let scroller = KeyScroller(reducesMotion: { false })
            let (window, host) = pages(scroller)
            for page in 1...3 {
                let last = try #require(scroller.glideView)
                scroller.scroll(lines: 15)
                #expect(scroller.glider.distanceLeft > 0)
                host.rootView = Pages(scroller: scroller, pages: [page])
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
                let shown = try #require(scroller.glideView)
                #expect(shown !== last)
                scroller.scroll(lines: 15)
                #expect(scroller.glider.pacedBy === shown, "its frames come from the page on screen")
                #expect(abs(scroller.glider.distanceLeft - scroller.line * 15) < 1, "nothing left of the last page's")
            }
            window.close()
        }

        /// Two pages on screen for a moment (one going, one coming): once either is gone, the keys scroll the other.
        @Test(arguments: [0, 1])
        func aPageThatLeavesHandsOver(stays: Int) async throws {
            let scroller = KeyScroller(reducesMotion: { false })
            let (window, host) = pages(scroller)
            host.rootView = Pages(scroller: scroller, pages: [0, 1])
            host.layoutSubtreeIfNeeded()
            host.rootView = Pages(scroller: scroller, pages: [stays])
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
            #expect(scroller.canScroll, "page \(stays) is on screen")
            window.close()
        }

        /// The user's own scroll ends a glide.
        @Test func theUsersScrollTakesOver() throws {
            let scroller = KeyScroller(reducesMotion: { false })
            let window = window(scroller)
            scroller.scroll(lines: 15)
            NotificationCenter.default.post(
                name: NSScrollView.didLiveScrollNotification, object: scroller.glideView)
            #expect(scroller.glider.distanceLeft == 0)
            window.close()
        }
    }
#endif
