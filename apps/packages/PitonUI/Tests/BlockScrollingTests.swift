#if os(macOS)
    import AppKit
    import Foundation
    import Mermaid
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// What holds a block: counts the vertical scrolls that reach it.
    @MainActor
    private final class Holder: NSView {
        var scrolls = 0
        override func scrollWheel(with event: NSEvent) { scrolls += 1 }
    }

    @MainActor
    private func verticalScroll(in window: NSWindow) throws -> NSEvent {
        let event = try #require(
            CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: -40, wheel2: 0, wheel3: 0))
        return try #require(NSEvent(cgEvent: event))
    }

    @MainActor
    private func highlighter() -> CodeHighlighter {
        CodeHighlighter(
            Store(
                endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                unsent: .memory))
    }

    /// A vertical scroll over a code block (over its header, over its code, and from the code's text view up) goes to
    /// what holds the block, once: the block and its code handed it to each other until the stack ran out.
    @MainActor
    @Test func aVerticalScrollLeavesACodeBlock() throws {
        let theme = Theme(Theme.builtIn, appearance: .dark)
        let look = CodeBlockLook(theme: theme, typography: theme.typography)
        let code = MarkdownCode(language: "swift", code: "let a = 1", closed: true)
        let block = CodeBlockView(code: code, look: look, highlighter: highlighter())
        let window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 600, height: 200), styleMask: [.borderless], backing: .buffered,
            defer: false)
        let holder = Holder(frame: window.contentLayoutRect)
        window.contentView = holder
        holder.addSubview(block)
        block.frame = CGRect(x: 0, y: 0, width: 500, height: look.height(code, width: 500))
        block.layoutSubtreeIfNeeded()
        let event = try verticalScroll(in: window)
        #expect(SidewaysScroll.isVertical(event))
        block.scrollWheel(with: event)
        #expect(holder.scrolls == 1)
        // From inside: the code's own scroll view, as the text view under the pointer forwards it.
        let inner = try #require(block.subviews.compactMap { $0 as? CodeBody }.first?.subviews.first as? NSScrollView)
        inner.scrollWheel(with: event)
        #expect(holder.scrolls == 2)
    }

    /// The same over a diagram on its Source page, whose code is a block inside the block.
    @MainActor
    @Test func aVerticalScrollLeavesADiagramShowingItsSource() throws {
        let theme = Theme(Theme.builtIn, appearance: .dark)
        let look = CodeBlockLook(theme: theme, typography: theme.typography)
        let diagram = MarkdownDiagram(source: "graph TD\n A --> B")
        let drawn = try MermaidDiagram(
            source: diagram.source, theme: DiagramTheme(background: .black, foreground: .white))
        let block = DiagramBlockView(
            diagram: diagram, drawn: drawn, page: .source, look: look, highlighter: highlighter(),
            actions: .init(open: .none, show: { _ in }))
        let holder = Holder(frame: CGRect(x: 0, y: 0, width: 600, height: 300))
        holder.addSubview(block)
        block.frame = CGRect(
            x: 0, y: 0, width: 500,
            height: DiagramBlockView.height(diagram, drawn: drawn, page: .source, width: 500, look: look))
        block.layoutSubtreeIfNeeded()
        let window = NSWindow(
            contentRect: holder.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = holder
        let event = try verticalScroll(in: window)
        block.scrollWheel(with: event)
        #expect(holder.scrolls == 1)
        let source = try #require(block.subviews.compactMap { $0 as? CodeBody }.first)
        source.scrollWheel(with: event)
        #expect(holder.scrolls == 2)
    }

    /// A message's text view, 500 wide, in a window's `Holder`.
    @MainActor
    private final class Message {
        let window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 600, height: 300), styleMask: [.borderless], backing: .buffered,
            defer: false)
        let holder: Holder
        let view = TextKitView.make()
        private let state = TextState<MarkdownText>()

        init() {
            holder = Holder(frame: window.contentLayoutRect)
            window.contentView = holder
            view.configure()
            holder.addSubview(view)
        }

        /// Shows `text`, laid out with its blocks' views made.
        func show(_ text: String, appearance: Appearance = .dark) throws {
            let theme = Theme(Theme.builtIn, appearance: appearance)
            let source = MarkdownText(
                document: MarkdownDocument(text, streaming: false),
                style: MarkdownStyle(theme: theme, typography: theme.typography, tone: .primary),
                embeds: .blocks(
                    theme: theme, typography: theme.typography, highlighter: highlighter(), openInspector: .none,
                    showingSource: [], folding: .whole, show: { _, _ in }))
            let size = try #require(
                state.size(source, proposal: ProposedViewSize(width: 500, height: nil), view: view))
            view.frame = CGRect(origin: .zero, size: size)
            holder.layoutSubtreeIfNeeded()
        }

        /// The view under a pointer in the middle of the message.
        func under() throws -> NSView {
            try #require(holder.hitTest(CGPoint(x: view.frame.midX, y: view.frame.midY)))
        }
    }

    private let wide = "a cell long enough that three of them never fit the message"

    /// A table of one row under its header, each cell `cell`.
    private func table(_ cell: String) -> String {
        "| a | b | c |\n| --- | --- | --- |\n| \(cell) | \(cell) | \(cell) |"
    }

    /// A vertical scroll with the pointer over a table goes to the conversation, once: a table that fits is the
    /// message's text; one too wide for it is a block of its own.
    @MainActor
    @Test(arguments: ["short", wide])
    func aVerticalScrollLeavesATable(cell: String) throws {
        let message = Message()
        try message.show(table(cell))
        try message.under().scrollWheel(with: try verticalScroll(in: message.window))
        #expect(message.holder.scrolls == 1)
    }

    /// Counts the sideways scrolls a block's scroll view gets, in place of AppKit's scrolling. No stored state of its own:
    /// it takes the class of a scroll view already made.
    private final class CountingSideways: SidewaysScroll.Sideways {
        static var scrolls = 0
        override func scrollSideways(with event: NSEvent) { Self.scrolls += 1 }
    }

    /// A sideways scroll over a wide table is the table's, which has room to move: it never reaches the conversation. The
    /// move itself is AppKit's, and it makes none while the display sleeps, so it isn't waited for.
    @MainActor
    @Test func aSidewaysScrollMovesAWideTable() throws {
        let message = Message()
        try message.show(table(wide))
        let under = try message.under()
        let scroll = try #require(under.enclosingScrollView as? SidewaysScroll.Sideways)
        object_setClass(scroll, CountingSideways.self)
        CountingSideways.scrolls = 0
        let wheel = try #require(
            CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: 0, wheel2: -40, wheel3: 0))
        under.scrollWheel(with: try #require(NSEvent(cgEvent: wheel)))
        #expect(CountingSideways.scrolls == 1)
        #expect(message.holder.scrolls == 0)
        #expect(scroll.contentView.bounds.minX == 0)
        scroll.contentView.scroll(to: CGPoint(x: 40, y: 0))
        #expect(scroll.contentView.bounds.minX == 40)
    }

    /// A wide table given more rows (a streaming message) or another theme's look keeps its view, which shows them.
    @MainActor
    @Test func aWideTableKeepsItsViewAsItChanges() throws {
        let message = Message()
        try message.show(table(wide))
        let block = try #require(message.view.subviews.compactMap { $0 as? TableBlockView }.first)
        let text = try #require(try message.under() as? TextKitView)
        let color = { text.textStorage?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor }
        let height = block.frame.height
        let dark = try #require(color())
        try message.show(table(wide) + "\n| last | row | here |")
        #expect(block.frame.height > height)
        #expect(text.string.hasSuffix("last\trow\there"))
        #expect(text.frame.height == block.frame.height, "the rows fill the block")
        try message.show(table(wide), appearance: .light)
        #expect(message.view.subviews.compactMap { $0 as? TableBlockView } == [block])
        #expect(block.frame.height == height)
        #expect(color() != dark)
    }
#endif
