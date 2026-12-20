#if os(macOS)
    import AppKit
    import PitonBenchFixture
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// A conversation row's height, worked out without a view (`RowLayouts`), is the height its row draws: each text a
    /// row shows takes exactly the room its layout gave it, and no part reaches past the row. Checked over the bench's
    /// long conversation (Markdown, lists, code blocks, user messages, tool runs) at three column widths, with its folds
    /// closed and opened.
    @MainActor
    struct RowLayoutTests {
        private let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)

        private var style: RowStyle {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            return RowStyle(theme: theme, typography: theme.typography)
        }

        private func layouts() -> RowLayouts {
            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            return RowLayouts(context: context, style: style)
        }

        /// The bench conversation's rows, as the model groups them.
        private func rows() throws -> [ConversationRow] {
            let conversation = LongConversation(count: 60)
            let data = try JSONEncoder().encode(conversation.snapshot(seq: 0, status: .idle))
            var model = SessionModel(session: LongConversation.session)
            try model.apply(try JSONDecoder().decode(Snapshot.self, from: data))
            return model.entries.map { ConversationRow.entry($0, turnCopy: nil) }
        }

        @Test(arguments: [360.0, 620.0, 812.0])
        func eachTextTakesTheRoomItsLayoutGave(width: Double) throws {
            let layouts = layouts()
            var checked = 0
            for row in try rows() {
                for opened in [false, true] {
                    if opened { openFolds(row, layouts: layouts, width: width) }
                    let layout = layouts.layout(row, width: CGFloat(width))
                    for (id, source, frame) in texts(layout.parts) {
                        let drawn = try #require(drawnHeight(source, width: frame.width))
                        #expect(
                            abs(drawn - frame.height) < 1,
                            "\(row.id) \(id) at \(width): laid out \(frame.height), drawn \(drawn)")
                        checked += 1
                    }
                }
            }
            // 60 items are 12 turns: a prompt, agent messages with text, and tool runs with their inputs and outputs.
            #expect(checked >= 60, "\(checked) texts checked")
        }

        /// A row's height covers its parts, with its folds closed and opened.
        @Test func aRowsHeightCoversItsParts() throws {
            let layouts = layouts()
            for row in try rows() {
                for opened in [false, true] {
                    if opened { openFolds(row, layouts: layouts, width: 600) }
                    let layout = layouts.layout(row, width: 600)
                    for (id, frame) in frames(layout.parts) {
                        #expect(frame.maxY <= layout.height + 0.5, "\(row.id)'s \(id) past its height \(layout.height)")
                        #expect(frame.minY >= 0, "\(row.id)'s \(id) above its top")
                    }
                }
            }
        }

        /// Opening a tool run's fold makes its row taller, and closing it again gives back the height it had.
        @Test func aFoldChangesItsRowsHeight() throws {
            let layouts = layouts()
            let run = try #require(
                try rows().first { row in
                    if case .entry(.tools, _) = row { true } else { false }
                })
            let closed = layouts.layout(run, width: 600).height
            let taps = folds(layouts.layout(run, width: 600).parts)
            let tap = try #require(taps.first)
            tap()
            let opened = layouts.layout(run, width: 600).height
            #expect(opened > closed)
            tap()
            #expect(layouts.layout(run, width: 600).height == closed)
        }

        /// A pending message's status follows the prompt box and the link: the tail changes when the link drops (so its
        /// row is drawn again, saying Not sent), and its menu offers Edit only while the box is empty when the menu opens,
        /// not when the row was made.
        @Test func aPendingMessagesMenuIsWorkedOutAsItOpens() throws {
            let pending = PendingMessage(
                message: Store.Outgoing(
                    id: "m", session: LongConversation.session, text: "hi", mode: .followUp, draft: nil, images: [],
                    place: .conversation),
                stage: .unsent, markdown: MarkdownDocument("hi", streaming: false))
            #expect(
                TailContent(pending: [pending], connected: true) != TailContent(pending: [pending], connected: false))

            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            context.actions = ActionHandler(store: store)
            var boxEmpty = true
            context.queue = QueueRowActions(
                open: { _ in }, change: { _ in },
                pending: { message in
                    PendingStatus.of(
                        message, connected: true, retry: {}, edit: boxEmpty ? {} : nil, delete: {})
                })
            let style = style
            let node = RowBuilder(style: style, context: context).node(.tail(TailContent(pending: [pending])))
            let placed = RowPlacer(style: style).place(node, row: "tail", width: 600)
            let menu = try #require(
                placed.parts.lazy.compactMap { part -> (@MainActor () -> [MenuEntry])? in
                    guard case .line(_, let items, _, _, _) = part else { return nil }
                    return items.lazy.compactMap { item -> (@MainActor () -> [MenuEntry])? in
                        if case .menu(_, let entries) = item.item { entries } else { nil }
                    }.first
                }.first)
            #expect(menu().map { (entry: MenuEntry) in entry.id }.contains("edit"))
            // The user types into the box after the row was drawn.
            boxEmpty = false
            #expect(!menu().map { (entry: MenuEntry) in entry.id }.contains("edit"))
        }

        /// A user message with images lays out their strip at the strip's height, and that height is the SwiftUI
        /// strip's (`ImageStrip`): the count's line, its room, and the thumbnails.
        @Test func anImageStripIsAsTallAsTheSwiftUIOne() async throws {
            let json =
                #"{"type":"user","id":1,"timestamp":2,"content":[{"type":"text","text":"look"},"#
                + #"{"type":"image","image":1,"mime_type":"image/png"},"#
                + #"{"type":"image","image":2,"mime_type":"image/png"}]}"#
            let item = try JSONDecoder().decode(Item.self, from: Data(json.utf8))
            guard case .user(let user) = item else { throw Unexpected.notUser }
            let entry = ConversationEntry.user(UserDisplay(user))
            let placed = layouts().layout(.entry(entry, turnCopy: nil), width: 600)
            let strip = try #require(
                placed.parts.lazy.compactMap { part -> CGRect? in
                    if case .images(_, let sources, let frame) = part, sources.count == 2 { frame } else { nil }
                }.first)
            #expect(strip.height == NativeImageStrip.height(style))

            let theme = Theme(Theme.builtIn, appearance: .dark)
            let host = NSHostingView(
                rootView: ImageStrip(images: [.session(1, 1), .session(1, 2)], library: ImageLibrary(store: store))
                    .frame(width: 600)
                    .environment(\.theme, theme)
                    .environment(\.typography, theme.typography))
            host.frame = CGRect(x: 0, y: 0, width: 600, height: 400)
            host.layoutSubtreeIfNeeded()
            #expect(
                host.fittingSize.height == strip.height, "SwiftUI \(host.fittingSize.height), native \(strip.height)")
        }

        private enum Unexpected: Error {
            case notUser
        }

        /// A line of labels is as tall as a label draws one line, at every size the rows use.
        @Test func aLineIsALabelsHeight() {
            let style = style
            for font in [
                style.label, style.caption, style.footnote, style.data, style.callout, style.dataCallout, style.output,
            ] {
                let field = NSTextField(labelWithString: "Ag")
                field.font = font
                #expect(RowStyle.lineHeight(font) == field.fittingSize.height, "\(font.pointSize) pt")
            }
        }

        /// Plain text in a row (a summary, an agent message's text, a tool's output) is as tall as a wrapping label of
        /// the same lines, as SwiftUI's `Text` draws it, at every size the rows use.
        @Test func plainTextIsALabelsHeight() {
            let style = style
            for font in [style.caption, style.footnote, style.callout, style.output, style.label] {
                for lines in 1...4 {
                    let string = Array(repeating: "Ag", count: lines).joined(separator: "\n")
                    let text = NSAttributedString(string: string, attributes: [.font: font])
                    let measured = TextMeasurer<PlainText>().height(PlainText(text: text, wraps: true), width: 600)
                    let field = NSTextField(wrappingLabelWithString: string)
                    field.font = font
                    #expect(measured == field.fittingSize.height, "\(font.pointSize) pt, \(lines) lines")
                }
            }
        }

        /// A streaming message lays out again at its new length: the measurer keeps its unchanged pieces, and the height
        /// it gives matches a fresh measure of the whole text.
        @Test func aGrowingMessageMeasuresItsNewLength() throws {
            let style = style
            let embeds = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store)
            ).embeds(.entry(1), style: style)
            let grown = TextMeasurer<MarkdownText>()
            var text = ""
            for word in Words.deltas(400) {
                text += word
                let document = MarkdownDocument(text, streaming: true)
                let source = MarkdownText(document: document, style: style.markdown, embeds: embeds)
                let height = grown.height(source, width: 500)
                if text.count % 97 == 0 {
                    #expect(height == TextMeasurer<MarkdownText>().height(source, width: 500))
                }
            }
        }

        // MARK: Parts

        /// Opens every fold the row shows, then the folds that opening revealed, until none is left closed.
        private func openFolds(_ row: ConversationRow, layouts: RowLayouts, width: Double) {
            var opened = 0
            while opened < 50 {
                let closed = folds(layouts.layout(row, width: CGFloat(width)).parts)
                    .dropFirst(opened)
                guard let tap = closed.first else { return }
                tap()
                opened += 1
            }
        }

        /// The lines that open or close a fold, in the order the row shows them.
        private func folds(_ parts: [PlacedPart]) -> [@MainActor () -> Void] {
            parts.flatMap { part -> [@MainActor () -> Void] in
                switch part {
                case .line(_, _, _, let tap, _): tap.map { [$0] } ?? []
                case .scroll(_, _, _, let inner): folds(inner)
                case .text, .card, .box, .images, .rule, .bar, .button, .tooltip: []
                }
            }
        }

        private func texts(_ parts: [PlacedPart]) -> [(String, RowTextSource, CGRect)] {
            parts.flatMap { part -> [(String, RowTextSource, CGRect)] in
                switch part {
                case .text(let id, let source, let frame): [(id, source, frame)]
                case .scroll(_, _, _, let inner): texts(inner)
                case .line, .card, .box, .images, .rule, .bar, .button, .tooltip: []
                }
            }
        }

        /// Every part's frame in the row's space; a scroll box's content stays inside its box, so only the box counts.
        private func frames(_ parts: [PlacedPart]) -> [(String, CGRect)] {
            parts.compactMap { part -> (String, CGRect)? in
                switch part {
                case .text(let id, _, let frame), .line(let id, _, let frame, _, _), .card(let id, _, let frame, _),
                    .box(let id, let frame), .scroll(let id, let frame, _, _), .images(let id, _, let frame),
                    .rule(let id, _, let frame), .bar(let id, _, let frame), .button(let id, _, _, _, let frame),
                    .tooltip(let id, _, let frame):
                    (id, frame)
                }
            }
        }

        /// The height the row's own text view draws `source` at, given the part's width.
        private func drawnHeight(_ source: RowTextSource, width: CGFloat) -> CGFloat? {
            let view = TextKitView.make()
            view.configure()
            let proposal = ProposedViewSize(width: width + source.bleed * 2, height: nil)
            switch source {
            case .markdown(let source):
                return TextState<MarkdownText>().size(source, proposal: proposal, view: view)?.height
            case .plain(let source): return TextState<PlainText>().size(source, proposal: proposal, view: view)?.height
            case .code(let source): return TextState<CodeText>().size(source, proposal: proposal, view: view)?.height
            }
        }
    }
#endif
