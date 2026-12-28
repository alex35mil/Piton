#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing
    import WebKit

    @testable import PitonKit
    @testable import PitonUI

    extension FieldTypingTests {
        /// A preview's page and the keyboard focus.
        @MainActor @Suite struct PageFocus {
            @Observable final class Shown {
                var page = 0
                var focused = false
                var html = ""
                @ObservationIgnored var reads = 0
            }

            /// The page as the panel has it: another page is another view.
            struct Screen: View {
                let shown: Shown

                var body: some View {
                    PageView(
                        page: PreviewPageRef(
                            revision: PreviewRevisionRef(preview: 1, revision: 1), variant: shown.page),
                        html: Data("<p>\(shown.page)\(shown.html)".utf8),
                        fit: PreviewFit(layout: CGSize(width: 300, height: 200), scale: 1),
                        focused: Binding(get: { shown.focused }, set: { shown.focused = $0 }), failed: { _ in },
                        loaded: { if $0 != nil { shown.reads += 1 } }
                    )
                    .id(shown.page)
                }
            }

            init() {
                let folder = FileManager.default.temporaryDirectory.appending(path: "piton-page-rules-\(getpid())")
                PageIsolation.ruleStore = { WKContentRuleListStore(url: folder) }
            }

            private func settled(_ window: NSWindow, _ done: () -> Bool) async throws {
                for _ in 0..<200 where !done() {
                    window.contentView?.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(20))
                }
                #expect(done())
            }

            /// A panel that opened by itself leaves the keyboard where it was, whatever its page does.
            @Test(arguments: [
                "<input autofocus>", "<script>setInterval(() => window.focus(), 50)</script>",
                "<input id=i><script>setInterval(() => document.getElementById('i').focus(), 50)</script>",
                "<dialog id=d><input autofocus></dialog><script>document.getElementById('d').showModal()</script>",
            ])
            func aPageDoesntTakeTheFocusByItself(_ html: String) async throws {
                let shown = Shown()
                shown.html = html
                let window = await KeyWindow.showing(Screen(shown: shown), size: CGSize(width: 300, height: 200))
                defer { window.close() }
                try await Task.sleep(for: .milliseconds(800))
                #expect(!(window.firstResponder is PageWebView) && !shown.focused)
            }

            /// A window as the window server says whether anybody sees it, to WebKit too.
            private final class SeenWindow: NSWindow {
                var isSeen = false {
                    didSet {
                        NotificationCenter.default.post(
                            name: NSWindow.didChangeOcclusionStateNotification, object: self)
                    }
                }
                override var isVisible: Bool { true }
                override var occlusionState: NSWindow.OcclusionState { isSeen ? .visible : [] }
            }

            /// Loaded, a web view is still white: the page shows, and is read, once it's painted. And it goes as it's closed,
            /// whatever still waits in it.
            @Test func aPageShowsOnceItsPainted() async throws {
                let shown = Shown()
                let window = SeenWindow(
                    contentRect: CGRect(x: 0, y: 0, width: 300, height: 200), styleMask: [.titled], backing: .buffered,
                    defer: false)
                window.isReleasedWhenClosed = false
                let host = NSHostingView(rootView: AnyView(Screen(shown: shown)))
                window.contentView = host
                defer { window.close() }
                func web(in view: NSView) -> PageWebView? {
                    view as? PageWebView ?? view.subviews.lazy.compactMap(web).first
                }
                try await settled(window) { web(in: host).map { !$0.isLoading && $0.url != nil } ?? false }
                try await Task.sleep(for: .milliseconds(200))
                #expect(web(in: host)?.alphaValue == 0 && shown.reads == 0)
                window.isSeen = true
                try await settled(window) { web(in: host)?.alphaValue == 1 }
                #expect(shown.reads == 1)

                weak var closed = web(in: host)
                let reader = PageReader(try #require(closed), scale: { 1 })
                let waiting = Task { await reader.escaped() }
                try await Task.sleep(for: .milliseconds(100))
                host.rootView = AnyView(EmptyView())
                try await settled(window) { closed == nil }
                #expect(await waiting.value == false)
            }

            /// The page that takes another's place takes its focus over, and none takes it by itself.
            @Test func theNextPageHasTheFocusOfTheLast() async throws {
                let shown = Shown()
                let window = await KeyWindow.showing(Screen(shown: shown), size: CGSize(width: 300, height: 200))
                func has() -> Bool { window.firstResponder is PageWebView }
                try await Task.sleep(for: .milliseconds(300))
                #expect(!has() && !shown.focused)
                shown.focused = true
                try await settled(window) { has() }
                let first = window.firstResponder
                shown.page = 1
                try await settled(window) { has() && window.firstResponder !== first }
                #expect(shown.focused)
                shown.focused = false
                try await settled(window) { !has() }
            }
        }
    }
#endif
