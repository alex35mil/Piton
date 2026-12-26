#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// Code that draws only what's in view, in a window never shown.
    @MainActor
    struct CodeCanvasTests {
        private let theme = Theme(Theme.builtIn, appearance: .dark)
        private var style: CodeStyle {
            CodeStyle.cached(theme: theme, typography: theme.typography, size: .footnote)
        }

        private func lines(_ range: ClosedRange<Int>, text: (Int) -> String = { "line \($0)" }) -> [CodeRow] {
            range.map { .line(CodeLine(runs: [CodeRun(text: text($0))], number: .one($0), change: .none)) }
        }

        private func column(_ rows: [CodeRow]) -> CodeColumn { CodeColumn(rows, style: style, inset: 8) }

        /// A canvas of `columns` in a window 600 by 300.
        private func show(
            _ columns: [CodeColumn], layout: CodeCanvasLayout = .full
        ) -> (window: NSWindow, scroll: CodeScrollView) {
            let scroll = CodeScrollView()
            scroll.frame = CGRect(x: 0, y: 0, width: 600, height: 300)
            let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = scroll
            scroll.canvas.show(columns, layout: layout, vertical: 4, edge: (.init(gray: 1, alpha: 1), 1))
            return (window, scroll)
        }

        private func mouse(
            _ type: NSEvent.EventType, _ point: CGPoint, in canvas: CodeCanvasView, clicks: Int = 1,
            _ flags: NSEvent.ModifierFlags = []
        ) -> NSEvent {
            NSEvent.mouseEvent(
                with: type, location: canvas.convert(point, to: nil), modifierFlags: flags, timestamp: 0,
                windowNumber: canvas.window!.windowNumber, context: nil, eventNumber: 0, clickCount: clicks,
                pressure: 1)!
        }

        /// The point of a place in the first column.
        private func point(_ column: CodeColumn, _ row: Int, _ offset: Int) -> CGPoint {
            let box = column.caret(at: CodePosition(row: row, offset: offset))
            return CGPoint(x: box.minX + 0.5, y: box.midY + 4)
        }

        private func copied(_ canvas: CodeCanvasView) -> String? {
            let board = NSPasteboard.general
            let before = board.string(forType: .string)
            defer {
                board.clearContents()
                if let before { board.setString(before, forType: .string) }
            }
            board.clearContents()
            canvas.copy(nil)
            return board.string(forType: .string)
        }

        @Test func placesAndPointsAgree() {
            let column = column(lines(1...50) { "\tlet é\($0) = \"👋\"" })
            for position in [(0, 0), (3, 4), (20, 7), (49, 12)].map({ CodePosition(row: $0.0, offset: $0.1) }) {
                let box = column.caret(at: position)
                #expect(column.position(at: CGPoint(x: box.minX, y: box.midY)) == position)
                #expect(column.position(of: column.index(of: position)) == position)
            }
            #expect(column.position(at: CGPoint(x: 0, y: -9)) == CodePosition(row: 0, offset: 0))
            #expect(column.position(at: CGPoint(x: 0, y: 1e6)) == column.end)
        }

        /// The rows sit where TextKit puts them in a message's code, at every size: a diff looks the same in both.
        @Test(arguments: [TextSize.footnote, .callout, .message(.text)])
        func rowsAreAsTallAsInATextView(size: TextSize) {
            let style = CodeStyle(theme: theme, typography: theme.typography, size: size)
            let rows = lines(1...3) + [.gap(lines: 2)] + lines(6...7) + [.blank, .omitted(lines: 1)]
            let text = TextKitView.make()
            text.configure()
            let source = CodeText(rows: rows, style: style, inset: 8, minWidth: 0, trailing: 8)
            let whole = TextState<CodeText>().size(source, proposal: .unspecified, view: text)
            #expect(whole?.height == CodeColumn(rows, style: style, inset: 8).height)
        }

        /// The longest line is measured although it's far from what shows, tabs counted as wide as they are.
        @Test func aColumnIsAsWideAsItsLongestLine() {
            let long = String(repeating: "w", count: 300)
            var rows = lines(1...3000)
            rows[2500] = .line(CodeLine(runs: [CodeRun(text: long)], number: .one(2501), change: .none))
            let width = (long as NSString).size(withAttributes: [.font: style.font]).width
            #expect(column(rows).width > width)
        }

        @Test func aDragSelectsAndCopiesOnlyTheCode() {
            let column = column([lines(1...1)[0], .gap(lines: 3)] + lines(5...9))
            let (window, scroll) = show([column])
            let canvas = scroll.canvas
            canvas.mouseDown(with: mouse(.leftMouseDown, point(column, 0, 2), in: canvas))
            #expect(!canvas.hasSelection && !canvas.acceptsFirstResponder, "a click selects nothing")
            canvas.mouseDragged(with: mouse(.leftMouseDragged, point(column, 2, 4), in: canvas))
            canvas.mouseUp(with: mouse(.leftMouseUp, point(column, 2, 4), in: canvas))
            #expect(copied(canvas) == "ne 1\nline")
            #expect(window.firstResponder === canvas, "\u{2318}C reaches it")
            canvas.mouseDown(with: mouse(.leftMouseDown, point(column, 3, 1), in: canvas, clicks: 2))
            canvas.mouseUp(with: mouse(.leftMouseUp, point(column, 3, 1), in: canvas))
            #expect(copied(canvas) == "line", "a word")
            canvas.mouseDown(with: mouse(.leftMouseDown, point(column, 4, 6), in: canvas, .shift))
            canvas.mouseUp(with: mouse(.leftMouseUp, point(column, 4, 6), in: canvas))
            #expect(copied(canvas) == "line 6\nline 7", "shift goes on from the selection")
            canvas.selectAll(nil)
            #expect(copied(canvas) == "line 1\nline 5\nline 6\nline 7\nline 8\nline 9")
            window.makeFirstResponder(nil)
            #expect(!canvas.hasSelection, "another view took the focus")
            window.close()
        }

        /// A selection stays in the side it started on.
        @Test func aSelectionStaysOnItsSide() {
            let (old, new) = (column(lines(1...9) { "old \($0)" }), column(lines(1...9) { "new \($0)" }))
            let (window, scroll) = show([old, new], layout: .sides)
            let canvas = scroll.canvas
            canvas.mouseDown(with: mouse(.leftMouseDown, point(old, 0, 0), in: canvas))
            canvas.mouseDragged(with: mouse(.leftMouseDragged, CGPoint(x: 500, y: point(old, 1, 0).y), in: canvas))
            canvas.mouseUp(with: mouse(.leftMouseUp, .zero, in: canvas))
            #expect(copied(canvas) == "old 1\nold 2")
            window.close()
        }

        @Test func aFoldOpensOnAClickAndWhatsAboveStays() {
            var opened: [Int] = []
            let rows = lines(1...40) + [.gap(lines: 100, fold: 41)] + lines(141...200)
            let first = column(rows)
            let (window, scroll) = show([first])
            let canvas = scroll.canvas
            canvas.open = { opened.append($0) }
            let top = first.map.top(of: 35)
            canvas.scroll(CGPoint(x: 0, y: top + 4))
            canvas.mouseDown(with: mouse(.leftMouseDown, point(first, 40, 0), in: canvas))
            #expect(opened == [41])
            let next = column(lines(1...200))
            canvas.show([next], layout: .full, vertical: 4, edge: (.init(gray: 1, alpha: 1), 1))
            #expect(abs(scroll.contentView.bounds.minY - (next.map.top(of: 35) + 4)) < 1)
            window.close()
        }

        /// More context above what shows pushes it down: the line at the top stays at the top.
        @Test func theTopLineStaysWhenLinesAppearAboveIt() {
            let before = column([.gap(lines: 90, fold: 1)] + lines(91...300))
            let after = column(lines(1...300))
            let (window, scroll) = show([before])
            scroll.canvas.scroll(CGPoint(x: 0, y: before.map.top(of: 60) + 4))
            scroll.canvas.show([after], layout: .full, vertical: 4, edge: (.init(gray: 1, alpha: 1), 1))
            // Row 60 there was line 150.
            #expect(abs(scroll.contentView.bounds.minY - (after.map.top(of: 149) + 4)) < 1)
            window.close()
        }

        @Test func voiceOverReadsItsText() throws {
            let column = column(lines(1...60))
            let (window, scroll) = show([column])
            let text = try #require(scroll.canvas.accessibilityChildren()?.first as? NSAccessibilityElement)
            #expect(text.accessibilityRole() == .textArea && text.accessibilityNumberOfCharacters() == column.length)
            #expect((text.accessibilityValue() as? String)?.hasPrefix("line 1\nline 2\n") == true)
            let range = text.accessibilityRange(forLine: 1)
            #expect(
                text.accessibilityString(for: range) == "line 2\n" && text.accessibilityLine(for: range.location) == 1)
            #expect(text.accessibilityFrame(for: NSRange(location: 0, length: 4)).height == style.lineHeight)
            let shown = text.accessibilityVisibleCharacterRange()
            #expect(shown.location == 0 && shown.length < column.length)
            window.close()
        }
    }
#endif
