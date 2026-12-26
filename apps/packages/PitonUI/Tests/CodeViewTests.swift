#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// Code in a window never shown.
    @MainActor
    struct CodeViewTests {
        private let file = CodeRow.lines(HighlightedCode(lines: [[CodeRun(text: "a")]]), numbered: true)
        private let diff: [CodeRow] = [
            .line(CodeLine(runs: [CodeRun(text: "a")], number: .pair(old: 1, new: 1), change: .none)),
            .line(CodeLine(runs: [CodeRun(text: "b")], number: .pair(old: nil, new: 2), change: .added)),
        ]

        private func texts(_ view: NSView) -> [TextKitView] {
            view.subviews.flatMap { ($0 as? TextKitView).map { [$0] } ?? texts($0) }
        }

        private func settle(_ host: NSView) async throws {
            for _ in 0..<5 {
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
            }
        }

        /// A view that showed a file's lines, then a diff's: the bands reach its edge, as in one that showed the diff
        /// from the start.
        @Test func aDiffAfterAFileIsAsWideAsTheView() async throws {
            let host = NSHostingView(rootView: PitonCode(file, height: .whole))
            let window = window(host)
            try await settle(host)
            host.rootView = PitonCode(diff, height: .whole)
            try await settle(host)
            #expect(try #require(texts(host).first).frame.width >= 590)
            window.close()
        }

        /// What scrolls down fills its view, whether it shows a file, then a diff, or a diff's two sides.
        @Test func whatScrollsFillsItsView() async throws {
            let host = NSHostingView(rootView: AnyView(PitonCode(file)))
            let window = window(host)
            let views = [
                (AnyView(PitonCode(diff)), [600]), (AnyView(PitonCode(diff, height: .page)), [600]),
                (AnyView(PitonSideBySideCode(file)), [299, 299]), (AnyView(PitonSideBySideCode(diff)), [299, 299]),
            ]
            for (view, widths) in views {
                host.rootView = view
                try await settle(host)
                let canvas = try #require(canvases(host).first)
                #expect(canvas.columns.map(\.width).elementsEqual(widths.map { CGFloat($0) }) { abs($0 - $1) <= 1 })
                #expect(canvas.frame.height >= 299, "down to the bottom")
            }
            window.close()
        }

        private func canvases(_ view: NSView) -> [CodeCanvasView] {
            view.subviews.flatMap { ($0 as? CodeCanvasView).map { [$0] } ?? canvases($0) }
        }

        private func window<Content: View>(_ host: NSHostingView<Content>) -> NSWindow {
            // The window keeps its size, whatever its content's own is.
            host.sizingOptions = []
            host.frame = CGRect(x: 0, y: 0, width: 600, height: 300)
            let window = NSWindow(contentRect: host.frame, styleMask: .borderless, backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            return window
        }
    }
#endif
