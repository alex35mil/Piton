#if os(macOS)
    import AppKit
    import PitonBenchFixture
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A conversation row's height, worked out without a view (`RowLayouts`), is the height its row draws: the text a row
    /// shows takes exactly the room its layout gave it. Checked over the bench's long conversation (Markdown, lists, code
    /// blocks, user messages) at three column widths.
    @MainActor
    struct RowLayoutTests {
        private let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)

        private var style: RowStyle {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            return RowStyle(theme: theme, typography: theme.typography)
        }

        private func embeds(_ id: RowID) -> MarkdownEmbeds {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            return MarkdownEmbeds.blocks(
                theme: theme, typography: theme.typography, highlighter: CodeHighlighter(store), openInspector: .none,
                showingSource: []
            ) { _, _ in }
        }

        /// The bench conversation's entries, as the model groups them.
        private func entries() throws -> [ConversationEntry] {
            let conversation = LongConversation(count: 60)
            let data = try JSONEncoder().encode(conversation.snapshot(seq: 0, status: .idle))
            var model = SessionModel(session: LongConversation.session)
            try model.apply(try JSONDecoder().decode(Snapshot.self, from: data))
            return model.entries
        }

        @Test(arguments: [360.0, 620.0, 812.0])
        func aMessagesTextTakesTheRoomItsLayoutGave(width: Double) throws {
            let style = style
            let layouts = RowLayouts(embeds: embeds)
            var checked = 0
            for entry in try entries() {
                let row = ConversationRow.entry(entry, turnCopy: nil)
                let document: MarkdownDocument? =
                    switch entry {
                    case .assistant(let message): message.markdown
                    case .user(let user): user.markdown
                    case .tools, .summary, .notice, .run, .other, .rotation, .carryOver, .agentMessage: nil
                    }
                guard let document else { continue }
                let layout = layouts.layout(row, width: CGFloat(width), style: style)
                let text = try #require(layout.text)
                // The row's own text view, given the same source at the same width, as the row draws it.
                let source = layouts.source(document, tone: .primary, row: row.id, style: style)
                let view = TextKitView.make()
                view.configure()
                let state = TextState<MarkdownText>()
                let drawn = try #require(
                    state.size(
                        source, proposal: ProposedViewSize(width: text.width + source.bleed * 2, height: nil),
                        view: view))
                #expect(
                    abs(drawn.height - text.height) < 1,
                    "\(entry.id) at \(width): laid out \(text.height), drawn \(drawn.height)")
                checked += 1
            }
            // 60 items are 12 turns: a prompt and three agent messages each, every one with text.
            #expect(checked >= 12, "\(checked) messages checked")
        }

        /// A row's height covers its parts: its header, its text, its banner, and the room the row gives them.
        @Test func aRowsHeightCoversItsParts() throws {
            let style = style
            let layouts = RowLayouts(embeds: embeds)
            for entry in try entries() {
                let layout = layouts.layout(.entry(entry, turnCopy: nil), width: 600, style: style)
                for part in [layout.card, layout.header, layout.text, layout.banner, layout.line].compactMap({ $0 }) {
                    #expect(part.maxY <= layout.height + 0.5, "\(entry.id)'s \(part) past its height \(layout.height)")
                    #expect(part.minY >= 0)
                }
            }
        }

        /// A streaming message lays out again at its new length: the measurer keeps its unchanged pieces, and the height
        /// it gives matches a fresh measure of the whole text.
        @Test func aGrowingMessageMeasuresItsNewLength() throws {
            let style = style
            let layouts = RowLayouts(embeds: embeds)
            let id = RowID.entry(1)
            var text = ""
            for word in Words.deltas(400) {
                text += word
                let document = MarkdownDocument(text, streaming: true)
                let grown = layouts.measure(
                    layouts.source(document, tone: .primary, row: id, style: style), id: id, width: 500)
                if text.count % 97 == 0 {
                    let fresh = RowLayouts(embeds: embeds)
                    let whole = fresh.measure(
                        fresh.source(document, tone: .primary, row: id, style: style), id: id, width: 500)
                    #expect(grown == whole)
                }
            }
        }
    }
#endif
