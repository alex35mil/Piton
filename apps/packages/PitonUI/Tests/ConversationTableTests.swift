#if os(macOS)
    import AppKit
    import PitonBenchFixture
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// The controller over the Mac's real table, in a window never shown.
    @MainActor
    struct ConversationTableTests {
        /// A step's glide moves the table by its whole distance.
        @Test func aStepGlidesTheTable() throws {
            let (list, table, window) = try shown()
            // Measured from the content's end: rows above get their real heights on the way, which moves the offsets.
            var fromEnd: CGFloat { table.contentHeight - table.visible.minY }
            let start = fromEnd
            for _ in 0..<4 {
                list.handle(.move(.by(points: -330)))
                for _ in 0..<4 { list.glider.frame(elapsed: 1 / 60) }
            }
            #expect(list.position.mode == .gliding(toEnd: false))
            for _ in 0..<120 { list.glider.frame(elapsed: 1 / 60) }
            #expect(list.glider.distanceLeft == 0)
            #expect(abs(fromEnd - start - 1320) < 1, "\(fromEnd - start)")
            window.close()
        }

        private func shown() throws -> (ConversationListController, ConversationTable, NSWindow) {
            let conversation = LongConversation(count: 120)
            let data = try JSONEncoder().encode(conversation.snapshot(seq: 0, status: .idle))
            var model = SessionModel(session: LongConversation.session)
            try model.apply(try JSONDecoder().decode(Snapshot.self, from: data))
            let store = Store(
                endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                unsent: .memory)
            let theme = Theme(Theme.builtIn, appearance: .dark)
            let style = RowStyle(theme: theme, typography: theme.typography)
            let table = ConversationTable()
            let window = NSWindow(
                contentRect: CGRect(x: 0, y: 0, width: 700, height: 800), styleMask: [.borderless], backing: .buffered,
                defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = table.scroll
            let list = ConversationListController(style: style, view: table, reducesMotion: { false })
            list.place(column: .unbounded, bottomInset: 120)
            list.show(
                session: SessionRows(
                    session: LongConversation.session, view: nil,
                    context: RowContext(
                        store: store, session: LongConversation.session, images: ImageLibrary(store: store))),
                rows: ConversationRow.rows(entries: model.entries, turnCopies: [:], tail: TailContent()), start: .end)
            return (list, table, window)
        }
    }
#endif
