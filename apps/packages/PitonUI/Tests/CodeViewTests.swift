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

        /// A wrapped line's changed part is marked where its text is: on the second line, not on the first.
        @Test func aWrappedLinesMarkStaysWithItsText() async throws {
            let words = String(repeating: "word ", count: 24)
            func drawn(_ parts: [Range<Int>]) async throws -> NSBitmapImageRep {
                let line = CodeLine(
                    runs: [CodeRun(text: words)], number: .pair(old: nil, new: 1), change: .added, changedParts: parts)
                let host = NSHostingView(rootView: PitonCode([.line(line)], height: .wrapped))
                let window = window(host)
                try await settle(host)
                #expect(try #require(texts(host).first).frame.width <= 600, "nothing sideways")
                let image = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                host.cacheDisplay(in: host.bounds, to: image)
                window.close()
                return image
            }
            /// The rows of the picture that differ.
            func marked(_ part: Range<Int>) async throws -> Set<Int> {
                let (plain, marked) = (try await drawn([]), try await drawn([part]))
                return Set(
                    (0..<plain.pixelsHigh).filter { y in
                        stride(from: 0, to: plain.pixelsWide, by: 2).contains { x in
                            plain.colorAt(x: x, y: y) != marked.colorAt(x: x, y: y)
                        }
                    })
            }
            let first = try await marked(0..<4)
            let last = try await marked(115..<119)
            #expect(!first.isEmpty && !last.isEmpty)
            #expect(try #require(first.max()) < #require(last.min()))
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
