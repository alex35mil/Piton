#if os(macOS)
    import AppKit
    import PitonBenchFixture
    import PitonKit
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// The user's long messages fold: which do and to what height, what stays open, the place kept, and what the key and a
    /// search's match open.
    @MainActor
    struct MessageFoldsTests {
        private let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac, unsent: .memory)

        private static let style: RowStyle = {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            return RowStyle(theme: theme, typography: theme.typography)
        }()

        private func context() -> RowContext {
            RowContext(store: store, session: LongConversation.session, images: ImageLibrary(store: store))
        }

        private static func lines(_ count: Int, _ word: String = "line") -> String {
            (1...count).map { "\(word) \($0)" }.joined(separator: "\n")
        }

        private static func fenced(_ count: Int, _ word: String = "code") -> String {
            "```sh\n\(lines(count, word))\n```"
        }

        private static func user(_ id: Int, _ text: String) throws -> ConversationRow {
            let data = try JSONEncoder().encode(LongConversation.user(id: id, text: text))
            guard case .user(let user) = try JSONDecoder().decode(Item.self, from: data) else { throw Unexpected.item }
            return .entry(.user(UserDisplay(user)), turnCopy: nil)
        }

        private static func agent(_ id: Int, _ text: String) throws -> ConversationRow {
            let data = try JSONEncoder().encode(
                LongConversation.assistant(id: id, text: text, calls: [], streaming: false))
            guard case .assistant(let message) = try JSONDecoder().decode(Item.self, from: data) else {
                throw Unexpected.item
            }
            return .entry(.assistant(AssistantDisplay(message)), turnCopy: nil)
        }

        private enum Unexpected: Error { case item }

        private static func pending(_ text: String, _ place: Store.Outgoing.Place) -> ConversationRow {
            .tail(
                TailContent(pending: [
                    PendingMessage(
                        message: Store.Outgoing(
                            id: "m", session: LongConversation.session, text: MessageText(text), mode: .followUp,
                            draft: nil,
                            images: [], place: place),
                        stage: .unsent, markdown: MarkdownDocument(text, streaming: false, breaks: .hard))
                ]))
        }

        private static func queued(_ text: String) -> ConversationRow {
            let message = QueuedMessage(id: 1, lane: .followUp, text: text, state: .waiting)
            return .tail(
                TailContent(
                    queue: [message],
                    queueMarkdown: [message.id: MarkdownDocument(text, streaming: false, breaks: .hard)]))
        }

        // MARK: Which fold

        @Test func onlyAMessageOverTheLimitFolds() throws {
            let layouts = RowLayouts(context: context(), style: Self.style)
            let most = layouts.layout(try Self.user(1, Self.lines(MessageFold.most)), width: 600)
            #expect(most.folds.isEmpty)
            let over = layouts.layout(try Self.user(2, Self.lines(MessageFold.most + 1)), width: 600)
            let fold = try #require(over.folds.first)
            #expect(fold.isLong && fold.isCut && fold.hidesSome)
            #expect(over.height < most.height)
            let line = RowStyle.lineHeight(Self.style.markdown.body) + Self.style.lineSpacing
            // Lines broken by hand are a little closer than `line`, which adds up.
            #expect(abs(fold.shown - line * CGFloat(MessageFold.shown)) < line * 2, "whole lines: \(fold.shown)")
        }

        @Test func pendingAndQueuedMessagesFoldAsSentOnes() throws {
            let text = Self.lines(60)
            for row in [Self.pending(text, .conversation), Self.pending(text, .queue), Self.queued(text)] {
                let fold = RowLayouts(context: context(), style: Self.style).layout(row, width: 600).folds.first
                #expect(fold?.isCut == true)
            }
        }

        @Test func theAgentsRepliesDont() throws {
            let text = Self.lines(60) + "\n\n" + Self.fenced(60)
            let layout = RowLayouts(context: context(), style: Self.style).layout(try Self.agent(1, text), width: 600)
            #expect(layout.folds.isEmpty)
            #expect(
                layout.height
                    > CodeBlockLook.cached(theme: Self.style.theme, typography: Self.style.typography)
                    .height(MarkdownCode(language: "sh", code: Self.lines(60, "code"), closed: true), width: 600))
        }

        /// Long code folds on its own; opening it doesn't fold the message around it, and folding it again gives back the
        /// height it had.
        @Test func codeFoldsApartFromItsMessage() throws {
            let context = context()
            let layouts = RowLayouts(context: context, style: Self.style)
            let text = "Before\n\n\(Self.fenced(60))\n\nAfter"
            let row = try Self.user(1, text)
            let folded = layouts.layout(row, width: 600)
            #expect(folded.folds.first?.isLong == false && folded.folds.first?.hidesSome == true)
            context.refold(text, keeping: .above) { $0.toggleCode(Self.lines(60, "code")) }
            let open = layouts.layout(row, width: 600)
            #expect(open.height > folded.height * 2)
            #expect(open.folds.first?.isLong == false && open.folds.first?.hidesSome == false)
            context.refold(text, keeping: .above) { $0.foldAll() }
            let again = layouts.layout(row, width: 600)
            #expect(again.height == folded.height && again.folds.first?.isLong == false)
            #expect(try Self.user(2, "\(Self.fenced(CodeFold.most))").messages.count == 1)
            #expect(layouts.layout(try Self.user(2, Self.fenced(CodeFold.most)), width: 600).folds.isEmpty)
        }

        /// A pasted text folds as code does, its long lines wrapped: its block is as tall as what it draws.
        @Test func aPastedTextWrapsAndFolds() throws {
            let look = CodeBlockLook.cached(theme: Self.style.theme, typography: Self.style.typography)
            let words = String(repeating: "some words that wrap ", count: 20)
            let code = MarkdownCode(Paste(text: (1...28).map { "\($0) \(words)" }.joined(separator: "\r\n")))
            #expect(code.kind == .text && code.lineCount == 28 && CodeFold.isLong(code))
            let whole = look.height(code, width: 500)
            #expect(
                whole > look.height(code, width: 900)
                    && whole > look.height(code, width: 500, fold: .init(isOpen: false, toggle: {})) * 3)
            let view = CodeBlockView(code: code, look: look, highlighter: CodeHighlighter(store))
            view.frame = CGRect(x: 0, y: 0, width: 500, height: whole)
            view.layoutSubtreeIfNeeded()
            let text = try #require(view.markedText)
            #expect(text.string.contains("14 some words"))
            #expect(abs(text.frame.height - look.page(in: view.bounds).height) <= 1)
            #expect(text.frame.width < 500)
            view.frame.size = CGSize(width: 900, height: look.height(code, width: 900))
            view.layoutSubtreeIfNeeded()
            #expect(abs(text.frame.height - look.page(in: view.bounds).height) <= 1, "at another width too")
        }

        /// Opening code in a folded message opens the message: past its cut, nothing more would show.
        @Test func openingCodeOpensItsMessage() {
            var fold = MessageFold()
            fold.toggleCode("a")
            #expect(fold.isOpen && fold.openCode == ["a"])
            fold.toggleCode("a")
            #expect(fold.isOpen && fold.openCode.isEmpty)
        }

        /// The row draws a folded text cut at its frame, with all of it still there to select and copy.
        @Test func aFoldedTextIsCutButWhole() throws {
            let view = RowTextView()
            let text = Self.lines(100)
            let row = try Self.user(1, text)
            let parts = RowLayouts(context: context(), style: Self.style).layout(row, width: 600).parts
            let (source, frame) = try #require(
                parts.lazy.compactMap { part -> (RowTextSource, CGRect)? in
                    if case .text("user.text", let source, let frame) = part { (source, frame) } else { nil }
                }.first)
            view.show(source, frame: frame, linkColor: .red, marks: nil)
            let inner = try #require(view.subviews.compactMap { $0 as? TextKitView }.first)
            #expect(view.clipsToBounds && view.frame.height == frame.height)
            #expect(inner.frame.height > frame.height * 2)
            let storage = try #require(inner.textStorage)
            #expect(CopiedText.plain(storage, in: NSRange(location: 0, length: storage.length)) == text)
        }

        /// An opened message stays open from pending through queued to sent, whose item has no client id when it came from
        /// the queue.
        @Test func anOpenedMessageStaysOpenAsItLands() throws {
            let context = context()
            let text = Self.lines(60)
            context.refold(text, keeping: .above) { $0.toggle() }
            for row in [Self.pending(text, .queue), Self.queued(text), try Self.user(9, text)] {
                let fold = RowLayouts(context: context, style: Self.style).layout(row, width: 600).folds.first
                #expect(fold?.isLong == true && fold?.isCut == false)
            }
        }

        // MARK: Place

        private struct Shown {
            let list: ConversationListController
            let view: StackedList
            let context: RowContext

            /// Where row `row`'s message shows, from the top of the screen.
            @MainActor func frame(_ row: Int) throws -> CGRect {
                let layouts = RowLayouts(context: context, style: MessageFoldsTests.style)
                let width = 400 - MessageFoldsTests.style.space.l * 2
                let fold = try #require(layouts.layout(list.rows[row], width: width).folds.last)
                return fold.frame.offsetBy(dx: 0, dy: view.top(of: row) - view.visible.minY)
            }
        }

        private func shown(_ entries: [ConversationRow], size: CGFloat = 800) -> Shown {
            let view = StackedList()
            let context = context()
            let list = ConversationListController(style: Self.style, view: view, reducesMotion: { true })
            view.size = CGSize(width: 400, height: size)
            list.place(column: .unbounded, bottomInset: 100)
            list.show(
                session: SessionRows(session: LongConversation.session, view: nil, context: context),
                rows: entries + [.end], start: .end)
            return Shown(list: list, view: view, context: context)
        }

        private func conversation(_ text: String) throws -> [ConversationRow] {
            try (1...10).map { try Self.agent($0, "Answer \($0)\n\nand more of it.") }
                + [Self.user(20, text), Self.agent(21, "Done.")]
        }

        /// Opening at the conversation's end keeps the message where it is and stops following; folding it from its control,
        /// scrolled to, keeps the control where it is.
        @Test func openingAndFoldingKeepThePlace() throws {
            let text = Self.lines(200)
            let shown = shown(try conversation(text))
            #expect(shown.list.position.mode == .following)
            let before = try shown.frame(10)
            shown.context.refold(text, keeping: .above) { $0.toggle() }
            let opened = try shown.frame(10)
            #expect(abs(opened.minY - before.minY) < 1 && opened.height > before.height * 3)
            guard case .reading = shown.list.position.mode else {
                Issue.record("expected reading, got \(shown.list.position.mode)")
                return
            }
            shown.list.handle(.move(.bottom))
            let end = try shown.frame(10).maxY
            shown.context.refold(text, keeping: .below) { $0.toggle() }
            #expect(abs(try shown.frame(10).maxY - end) < 1)
        }

        /// The key opens the message and its code, then folds both. Folded from its middle, taller than the screen, its top
        /// comes to the screen's.
        @Test func theKeyOpensAndFoldsEverything() throws {
            let text = Self.lines(200) + "\n\n" + Self.fenced(40)
            let shown = shown(try conversation(text))
            shown.list.toggleMessage()
            #expect(shown.context.folds[text].isOpen)
            #expect(shown.context.folds[text].openCode == [Self.lines(40, "code")])
            shown.list.handle(.move(.by(points: 1500)))
            #expect(try shown.frame(10).minY < 0)
            shown.list.toggleMessage()
            #expect(shown.context.folds[text] == MessageFold())
            let folded = try shown.frame(10)
            #expect(folded.minY >= 0 && folded.minY < 700, "\(folded)")
        }

        @Test func theKeyTakesTheLowestLongMessageOnScreen() throws {
            let (first, second) = (Self.lines(60, "first"), Self.lines(60, "second"))
            let rows = [
                try Self.user(1, first), try Self.user(2, second),
                try Self.agent(3, Self.lines(80).replacing("\n", with: "\n\n")),
            ]
            let shown = shown(rows, size: 1600)
            shown.list.toggleMessage()
            #expect(!shown.context.folds[first].isOpen && !shown.context.folds[second].isOpen, "none on screen")
            shown.list.handle(.move(.reveal(1)))
            shown.list.toggleMessage()
            #expect(!shown.context.folds[first].isOpen && shown.context.folds[second].isOpen)
        }

        // MARK: Search

        private func go(_ shown: Shown, to phrase: String, item: ItemID, visits: Int = 1) {
            shown.list.mark(
                RowMatches(
                    matcher: .phrase(phrase), items: [item],
                    current: ConversationFind.Place(item: item, index: 0), visits: visits))
        }

        /// Going to a match opens what hides it, and only that.
        @Test func aMatchOpensWhatHidesIt() throws {
            let code = Self.lines(60, "code")
            let text = Self.lines(6) + "\n\n" + Self.fenced(60) + "\n\n" + Self.lines(40, "after")
            let shown = shown(try conversation(text))
            go(shown, to: "line 2", item: 20)
            #expect(shown.context.folds[text] == MessageFold(), "it shows")
            go(shown, to: "after 38", item: 20, visits: 0)
            #expect(shown.context.folds[text].isOpen && shown.context.folds[text].openCode.isEmpty)
            shown.context.refold(text, keeping: .above) { $0.foldAll() }
            go(shown, to: "code 44", item: 20, visits: 5)
            #expect(shown.context.folds[text].isOpen && shown.context.folds[text].openCode == [code])
        }

        /// A result opened before the list has a frame opens its message once it has one, and shows the match.
        @Test func aMatchGoneToBeforeTheFrameOpensToo() throws {
            let text = Self.lines(100)
            let view = StackedList()
            let context = context()
            let list = ConversationListController(style: Self.style, view: view, reducesMotion: { true })
            list.place(column: .unbounded, bottomInset: nil)
            list.show(
                session: SessionRows(session: LongConversation.session, view: nil, context: context),
                rows: try conversation(text) + [.end], start: .end)
            let shown = Shown(list: list, view: view, context: context)
            go(shown, to: "line 90", item: 20)
            #expect(!context.folds[text].isOpen)
            view.size = CGSize(width: 400, height: 800)
            list.frameChanged()
            #expect(context.folds[text].isOpen)
            let frame = try shown.frame(10)
            let line = frame.minY + frame.height * 0.9
            #expect(line > 0 && line < 800, "\(frame)")
        }
    }
#endif
