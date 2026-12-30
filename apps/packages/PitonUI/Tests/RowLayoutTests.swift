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

        /// A tool run's block opens and closes by a click anywhere on its header, the card's padding included: collapsed,
        /// the header's and the status line's areas cover the whole card without overlapping; expanded, the header's
        /// covers all that's above the calls.
        @Test func aToolRunsPaddingIsClickable() throws {
            let layouts = layouts()
            let run = try #require(
                try rows().first { row in
                    if case .entry(.tools, _) = row { true } else { false }
                })
            let closed = layouts.layout(run, width: 600)
            let card = CGRect(x: 0, y: 0, width: 600, height: closed.height)
            let areas = tapAreas(closed.parts)
            try #require(areas.count == 2)
            #expect(areas[0].minX == card.minX && areas[0].minY == card.minY && areas[0].width == card.width)
            #expect(areas[1].minX == card.minX && areas[1].minY == areas[0].maxY && areas[1].width == card.width)
            #expect(areas[1].maxY == card.maxY)

            let toggle = try #require(folds(closed.parts).first)
            toggle()
            let opened = layouts.layout(run, width: 600).parts
            let calls = try #require(
                opened.lazy.compactMap { part -> CGRect? in
                    if case .scroll(_, let frame, _, _) = part { frame } else { nil }
                }.first)
            #expect(tapAreas(opened) == [CGRect(x: 0, y: 0, width: 600, height: calls.minY)])
        }

        /// Calls in an expanded block have a hairline between two when either is open, as far from the text above it as
        /// from the call below; closed ones have none between them.
        @Test func anOpenCallIsDividedFromItsNeighbors() throws {
            let layouts = layouts()
            let run = try #require(
                try rows().first { row in
                    if case .entry(.tools(let run), _) = row { run.calls.count >= 3 } else { false }
                })
            func calls() throws -> [PlacedPart] {
                try #require(
                    layouts.layout(run, width: 600).parts.lazy.compactMap { part -> [PlacedPart]? in
                        if case .scroll(_, _, _, let inner) = part { inner } else { nil }
                    }.first)
            }
            func dividers(_ parts: [PlacedPart]) -> [CGRect] {
                parts.compactMap { if case .rule(_, _, let frame) = $0 { frame } else { nil } }
            }
            let toggle = try #require(folds(layouts.layout(run, width: 600).parts).first)
            toggle()
            let closed = try calls()
            #expect(dividers(closed).isEmpty)

            // The second call open: one divider above it and one below.
            folds(closed)[1]()
            let one = try calls()
            let around = dividers(one)
            try #require(around.count == 2)
            let card = try #require(
                one.lazy.compactMap { if case .card(_, _, let frame, _) = $0 { frame } else { nil } }.first)
            let areas = tapAreas(one)
            #expect(around[0].minY - areas[0].maxY == style.space.m)
            #expect(areas[1].minY - around[0].maxY == style.space.m)
            #expect(around[1].minY == card.maxY)

            // The first opened too: still one divider between them.
            folds(one)[0]()
            #expect(dividers(try calls()).count == 2)
        }

        /// The user's messages, sent and pending, are narrower than the column and end at its trailing edge; the agent's
        /// text takes the whole width.
        @Test func theUsersMessagesSitAtTheTrailingEdge() throws {
            let layouts = layouts()
            func card(_ row: ConversationRow) throws -> CGRect {
                try #require(
                    layouts.layout(row, width: 600).parts.lazy.compactMap {
                        if case .card(_, _, let frame, _) = $0 { frame } else { nil }
                    }.first)
            }
            let sent = try #require(
                try rows().first { if case .entry(.user, _) = $0 { true } else { false } })
            let pending = [Store.Outgoing.Place.conversation, .queue].map { place in
                ConversationRow.tail(
                    TailContent(pending: [
                        PendingMessage(
                            message: Store.Outgoing(
                                id: "m", session: LongConversation.session, text: "hi", mode: .followUp, draft: nil,
                                images: [], place: place),
                            stage: .unsent, markdown: MarkdownDocument("hi", streaming: false))
                    ]))
            }
            for row in [sent] + pending {
                let frame = try card(row)
                #expect(frame.minX == 90 && frame.maxX == 600, "\(row.id): \(frame)")
            }
            let agent = try #require(
                try rows().first { if case .entry(.assistant, _) = $0 { true } else { false } })
            let text = try #require(texts(layouts.layout(agent, width: 600).parts).first)
            #expect(text.2.minX == 0 && text.2.width == 600)
        }

        /// A line's items are centered on its first row of text: an icon beside a message that wraps sits where it does
        /// beside one that doesn't.
        @Test func anIconStaysWithTheFirstRowOfAWrappingLabel() throws {
            let icon = LineItem.symbol("exclamationmark.triangle", size: 14, color: style.text)
            func line(_ text: String) -> (height: CGFloat, items: [(item: LineItem, frame: CGRect)]) {
                let label = LineItem.label(
                    style.line(text, font: style.callout, color: style.text), truncates: true, lines: 50)
                return RowPlacer(style: style).placeLine([icon, label], width: 200)
            }
            let short = line("Retrying")
            let long = line("Retrying: the upstream server said the request failed, and it will be sent again shortly")
            #expect(long.height > short.height * 1.5)
            #expect(long.items[0].frame == short.items[0].frame)
            #expect(long.items[1].frame.minY == short.items[1].frame.minY)
            #expect(long.items[1].frame.maxY <= long.height)
        }

        /// No card in the conversation has an outline, but for a queued message, which has no fill.
        @Test func onlyAQueuedMessageHasAnOutline() throws {
            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            let builder = RowBuilder(style: style, context: context)
            func looks(_ node: RowNode) -> [CardLook] {
                RowPlacer(style: style).place(node, row: "row", width: 600).parts.compactMap {
                    if case .card(_, let look, _, _) = $0 { look } else { nil }
                }
            }
            func pending(_ place: Store.Outgoing.Place) -> RowNode {
                let message = Store.Outgoing(
                    id: "m", session: LongConversation.session, text: "hi", mode: .followUp, draft: nil, images: [],
                    place: place)
                let pending = PendingMessage(
                    message: message, stage: .unsent, markdown: MarkdownDocument("hi", streaming: false))
                return builder.node(.tail(TailContent(pending: [pending])))
            }
            let summary = SummaryItem(id: 1, kind: .branch, text: "Went another way.")
            let nodes =
                try rows().map(builder.node) + [
                    builder.banner("Retrying", role: .warning, id: "notice"),
                    builder.node(.entry(.summary(summary), turnCopy: nil)), pending(.conversation),
                ]
            let cards = nodes.flatMap(looks)
            #expect(!cards.isEmpty)
            for look in cards { #expect(look.border == nil && look.fill != nil) }
            for look in looks(pending(.queue)) { #expect(look.border != nil && look.fill == nil) }
        }

        /// A line's view takes clicks over all its tap's area, its items drawn where the line has them.
        @Test func aLinesViewCoversItsTapsArea() throws {
            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            let style = style
            let symbol = LineItem.symbol("circle", size: 12, color: style.text)
            func shown(_ tap: LineTap) -> (view: RowLineView, item: CGRect)? {
                let node = RowNode.card(
                    "card", CardLook(fill: style.raised), padding: 12, .line("line", [symbol], tap: tap)
                )
                let placed = RowPlacer(style: style).place(node, row: "row", width: 200)
                let row = MessageRowView()
                row.frame = CGRect(x: 0, y: 0, width: 200, height: placed.height)
                row.show(
                    RowDrawing(
                        row: .end, parts: placed.parts, leading: 0, style: style, marks: nil, context: context))
                guard let view = row.subviews.lazy.compactMap({ $0 as? RowLineView }).first,
                    let item = view.subviews.first
                else { return nil }
                return (view, view.convert(item.frame, to: row))
            }
            let plain = try #require(shown(LineTap {}))
            let reaching = try #require(shown(.header(padding: 12, below: 12) {}))
            #expect(reaching.item == plain.item)
            #expect(plain.view.hitTest(CGPoint(x: 2, y: 2)) == nil)
            #expect(reaching.view.hitTest(CGPoint(x: 2, y: 2)) === reaching.view)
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

        /// A user message with images lays out their strip at the strip's height: the count's line, its room, and the
        /// thumbnails (`ImageStripMeasure`).
        @Test func anImageStripTakesItsMeasuredHeight() throws {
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
            #expect(strip.height == ImageStripMeasure.height(style))
        }

        /// An agent message card's header stays inside its card whatever the sender's name, a link or not: the name is
        /// cut, never the badges or the time after it, which is the day alone when there's no room for both. A name with
        /// room keeps its whole width. The narrowest card is a 375 pt phone's.
        @Test(arguments: [375.0, 402.0, 700.0])
        func aLongSenderNameLeavesRoomForTheBadges(screen: Double) throws {
            let width = screen - (style.space.l + style.space.m) * 2
            let long = "#779 Sessions section: a name much longer than any card of the conversation is wide, twice over"
            let old: UInt64 = 1_700_000_000_000
            for session in [SessionKey(7), nil] {
                for state in [WaitingMessageState.waiting, .held, .sending] {
                    let items = try header(name: long, session: session, state: state, sentAt: old, width: width)
                    for item in items { #expect(item.frame.maxX <= width + 0.5, "\(item) past \(width)") }
                    for (item, next) in zip(items, items.dropFirst()) {
                        #expect(item.frame.maxX <= next.frame.minX, "\(item) over \(next)")
                    }
                    let name = try #require(items.dropFirst().first)
                    #expect(name.frame.width > 20, "\(state): the name still shows, \(name.frame.width)")
                    #expect(name.frame.width < style.width(of: style.sectionLabel(long)))
                }
                let short = try header(name: "#7", session: session, state: .waiting, sentAt: old, width: width)
                #expect(short[1].frame.width == style.width(of: style.sectionLabel("#7")))
            }
        }

        /// A one-line label cut on the Mac ends with …: the text itself says how it's cut, since a label draws an
        /// attributed text by the text's own paragraph style, whatever the label's break mode.
        @Test func aCutLabelsTextSaysHowItsCut() throws {
            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            let text = style.line("longer than its line", font: style.caption, color: style.text)
            for (middle, mode) in [(false, NSLineBreakMode.byTruncatingTail), (true, .byTruncatingMiddle)] {
                let line = RowLineView()
                let placed = RowPlacer(style: style).placeLine(
                    [.label(text, truncates: true, middle: middle)], width: 60)
                line.show(placed.items, tap: nil, tooltip: nil, style: style, context: context, row: line)
                let label = try #require(line.subviews.lazy.compactMap { $0 as? NSTextField }.first)
                let paragraph =
                    label.attributedStringValue.attribute(.paragraphStyle, at: 0, effectiveRange: nil)
                    as? NSParagraphStyle
                #expect(paragraph?.lineBreakMode == mode)
            }
        }

        /// A running call's time ends at its line's right edge, however short it is: its text says so itself, since a label
        /// draws an attributed text by the text's own paragraph style, whatever the label's alignment.
        @Test func aRunningTimesTextAlignsRight() throws {
            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            let line = RowLineView()
            let since = Int64(Date().timeIntervalSince1970 * 1000)
            let placed = RowPlacer(style: style).placeLine(
                [.spacer(min: 0), .elapsed(since: since, font: style.caption, color: style.dim)], width: 200)
            #expect(placed.items.last?.frame.maxX == 200)
            line.show(placed.items, tap: nil, tooltip: nil, style: style, context: context, row: line)
            let label = try #require(line.subviews.lazy.compactMap { $0 as? NSTextField }.first)
            let paragraph =
                label.attributedStringValue.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
            #expect(paragraph?.alignment == .right)
        }

        /// The items of a waiting agent message's header, `width` wide.
        private func header(
            name: String, session: SessionKey?, state: WaitingMessageState, sentAt: UInt64, width: Double
        ) throws -> [(item: LineItem, frame: CGRect)] {
            let message = AgentMessage(
                id: 1, kind: .question, from: AgentMessageSender(name: name, session: session, chat: nil), text: "hi",
                sentAt: sentAt)
            let context = RowContext(
                store: store, session: LongConversation.session, images: ImageLibrary(store: store))
            let node = RowBuilder(style: style, context: context)
                .node(.tail(TailContent(waiting: [WaitingMessage(message: message, state: state)])))
            let padding = style.space.m * 2
            let placed = RowPlacer(style: style).place(node, row: "tail", width: CGFloat(width) + padding)
            return try #require(
                placed.parts.lazy.compactMap { part -> [(item: LineItem, frame: CGRect)]? in
                    guard case .line(let id, let items, let frame, _, _) = part, id.hasSuffix(".header") else {
                        return nil
                    }
                    return items.map { ($0.item, $0.frame.offsetBy(dx: -frame.minX, dy: 0)) }
                }.first)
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
                case .line(_, _, _, let tap, _): tap.map { [$0.action] } ?? []
                case .scroll(_, _, _, let inner): folds(inner)
                case .text, .card, .box, .images, .rule, .bar, .button, .tooltip: []
                }
            }
        }

        /// Where the row's own lines take clicks, in order; a scroll box's content is in its own space.
        private func tapAreas(_ parts: [PlacedPart]) -> [CGRect] {
            parts.compactMap { part in
                switch part {
                case .line(_, _, _, let tap, _): tap?.frame
                case .text, .card, .box, .scroll, .images, .rule, .bar, .button, .tooltip: nil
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
