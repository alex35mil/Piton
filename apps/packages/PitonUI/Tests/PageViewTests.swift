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
                        focused: Binding(get: { shown.focused }, set: { shown.focused = $0 }), failed: { _ in }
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
