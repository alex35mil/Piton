#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A search's matches in a message's text: found in reading order, its code included and its drawings not, placed by
    /// the text's own layout, and marked over it without changing it.
    @MainActor
    struct TextMatchTests {
        private var theme: Theme { Theme(Theme.builtIn, appearance: .dark) }

        private let markdown = """
            The **fire**wall asks first.

            ```sh
            one
            allow firewall
            firewall off
            ```

            ```mermaid
            graph TD; firewall
            ```

            Then the firewall is quiet.
            """

        private let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)

        private func text(_ markdown: String) -> MarkdownText {
            let style = RowStyle(theme: theme, typography: theme.typography)
            let context = RowContext(store: store, session: 1, images: ImageLibrary(store: store))
            return MarkdownText(
                document: MarkdownDocument(markdown, streaming: false), style: style.markdown,
                embeds: context.embeds(.entry(1), style: style))
        }

        private let firewall = TextMatcher.phrase("firewall")

        @Test func matchesAreFoundInReadingOrder() {
            let whole = NSMutableAttributedString()
            for piece in text(markdown).pieces(width: 400) { whole.append(piece.make()) }
            let found = TextMatch.all(firewall, in: whole).map { match in
                switch match {
                case .text(let range): "text \((whole.string as NSString).substring(with: range))"
                case .embedded(_, _, let index, let share): "code \(index) \((share * 3).rounded() / 3)"
                }
            }
            #expect(found.count == 4, "\(found)")
            #expect(found.first == "text firewall" && found.last == "text firewall", "\(found)")
            #expect(found[1].hasPrefix("code 0 0.33") && found[2].hasPrefix("code 1 0.66"), "\(found)")
        }

        @Test func eachMatchIsPlacedByTheTextsLayout() throws {
            let measurer = TextMeasurer<MarkdownText>()
            let height = measurer.height(text(markdown), width: 400)
            let tops = try (0..<4).map { try #require(measurer.top(of: $0, firewall)) }
            #expect(tops == tops.sorted() && Set(tops).count == 4, "\(tops)")
            #expect(tops[0] < 10 && tops[3] > height - 40, "\(tops) in \(height)")
            #expect(measurer.top(of: 9, firewall) == tops[3], "past the last: the last")
            #expect(measurer.top(of: 0, .phrase("nothing")) == nil)
        }

        @Test func aTextViewMarksItsMatchesAndTheCurrentOne() throws {
            let source = text("The **fire**wall asks.\n\nThe firewall again.")
            let view = TextKitView.make()
            view.configure()
            let state = TextState<MarkdownText>()
            let size = try #require(state.size(source, proposal: ProposedViewSize(width: 400, height: nil), view: view))
            view.frame = CGRect(origin: .zero, size: size)
            let before = view.string
            view.marks = MatchMarks(matcher: firewall, current: 1, color: .yellow)
            let marks = try #require(view.subviews.compactMap { $0 as? MatchMarksView }.first)
            let current = try #require(marks.currentPath?.boundingBox)
            #expect(current.minY > size.height / 3, "the second paragraph's: \(current)")
            #expect(current.width > 20 && current.width < 120)
            #expect(marks.hitTest(NSPoint(x: current.midX, y: current.midY)) == nil, "clicks reach the text")
            #expect(view.string == before)
            view.marks = nil
            #expect(!view.subviews.contains { $0 is MatchMarksView })
        }
    }
#endif
