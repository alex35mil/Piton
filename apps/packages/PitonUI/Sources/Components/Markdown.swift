import PitonKit
import SwiftUI

/// A message's Markdown (`MarkdownDocument`) as one native text view (`PitonTextView`), so a selection spans the whole
/// message: headings, paragraphs, lists and task lists, quotes, rules, and tables as its text (`MarkdownText`), code
/// blocks embedded in it (`CodeBlockView`), highlighted by the core once they're closed, and Mermaid diagrams
/// (`DiagramBlockView`), laid out once and opened in the window's Inspector (`openInspector`); a diagram that can't be
/// drawn shows as code with a note. Fonts, colors, and spacing come from the theme.
struct PitonMarkdown: View {
    let document: MarkdownDocument
    /// Highlights a code block: the core's reply, kept by content.
    let highlighter: CodeHighlighter
    /// The text's color: `.pending` for a queued message.
    var tone: MarkdownStyle.Tone = .primary
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.openInspector) private var openInspector
    /// The diagrams (by source) showing their source: kept while this view lives (scrolled far away and back, they
    /// show their drawing again).
    @State private var sources: Set<String> = []

    var body: some View {
        let style = MarkdownStyle.cached(theme: theme, typography: typography, tone: tone)
        PitonTextView(
            source: MarkdownText(
                document: document, style: style,
                embeds: embeds()),
            linkColor: theme.platformColor("color.accent.fg"))
    }

    private func embeds() -> MarkdownEmbeds {
        let shown = $sources
        return MarkdownEmbeds.blocks(
            theme: theme, typography: typography, highlighter: highlighter, openInspector: openInspector,
            showingSource: sources, folding: .whole
        ) { source, page in
            switch page {
            case .drawing: shown.wrappedValue.remove(source)
            case .source: shown.wrappedValue.insert(source)
            }
        }
    }
}

extension MarkdownEmbeds {
    /// How a message's long code shows.
    enum CodeFolding {
        /// All of it: the agent's.
        case whole
        /// Its beginning, unless it's among the `open` (by code); `toggle` opens or folds a block.
        case folding(open: Set<String>, toggle: @MainActor (_ code: String) -> Void)

        /// The fold of `code`; nil when all of it shows for good.
        func fold(of code: MarkdownCode) -> CodeFold? {
            switch self {
            case .whole: nil
            case .folding(let open, let toggle):
                CodeFold.isLong(code)
                    ? CodeFold(isOpen: open.contains(code.code), toggle: { toggle(code.code) }) : nil
            }
        }

        var open: Set<String> {
            switch self {
            case .whole: []
            case .folding(let open, _): open
            }
        }
    }

    /// A message's code blocks and diagrams, drawn natively in its text: a view made once per block, given the block's
    /// new code as it streams. A diagram is laid out when its block is built (its height is the layout's), once per
    /// source and look, and shows its drawing or, switched in its header, its source (`showingSource`, changed through
    /// `show`); one that can't be drawn is a code block with the reason after its language. Long code folds as
    /// `folding` says. Every view that draws a
    /// message's text uses these: `PitonMarkdown` and the conversation's native rows.
    @MainActor
    static func blocks(
        theme: Theme, typography: Typography, highlighter: CodeHighlighter, openInspector: OpenInspector,
        showingSource: Set<String>, folding: CodeFolding,
        show: @escaping @MainActor (_ source: String, MarkdownDiagram.Page) -> Void
    ) -> MarkdownEmbeds {
        let look = CodeBlockLook.cached(theme: theme, typography: typography)
        let diagrams = DiagramLook.cached(theme: theme, typography: typography)
        return MarkdownEmbeds(id: "markdown", sources: showingSource, openCode: folding.open) { embed, width in
            switch embed {
            case .code(let block):
                return code(
                    block, note: nil, fold: folding.fold(of: block), width: width, look: look, highlighter: highlighter)
            case .diagram(let diagram):
                switch diagrams.diagram(diagram.source) {
                case .drawn(let drawn):
                    let page: MarkdownDiagram.Page = showingSource.contains(diagram.source) ? .source : .drawing
                    let actions = DiagramBlockView.Actions(
                        open: openInspector, show: { page in show(diagram.source, page) })
                    let content = EmbeddedBlock.Content(
                        make: {
                            DiagramBlockView(
                                diagram: diagram, drawn: drawn, page: page, look: look, highlighter: highlighter,
                                actions: actions)
                        },
                        update: { view in
                            guard let view = view as? DiagramBlockView else { return false }
                            view.show(diagram, drawn: drawn, page: page, look: look)
                            return true
                        })
                    let height = DiagramBlockView.height(
                        diagram, drawn: drawn, page: page, width: width, look: look)
                    return Block(content: content, height: height, unfolded: height)
                case .failed(let failure):
                    return code(
                        MarkdownCode(language: "mermaid", code: diagram.source, closed: true), note: failure.note,
                        fold: nil, width: width, look: look, highlighter: highlighter)
                }
            }
        }
    }

    /// A code block's view and height; `note` follows its language (why a diagram shows as code).
    @MainActor
    private static func code(
        _ code: MarkdownCode, note: String?, fold: CodeFold?, width: CGFloat, look: CodeBlockLook,
        highlighter: CodeHighlighter
    ) -> Block {
        let content = EmbeddedBlock.Content(
            make: { CodeBlockView(code: code, note: note, fold: fold, look: look, highlighter: highlighter) },
            update: { view in
                guard let view = view as? CodeBlockView else { return false }
                view.show(code, note: note, fold: fold, look: look)
                return true
            })
        return Block(
            content: content, height: look.height(code, width: width, fold: fold),
            unfolded: look.height(code, width: width))
    }
}

extension MarkdownStyle {
    @MainActor private static var kept: [Tone: MarkdownStyle] = [:]

    /// The style for a theme and tone, built once while the theme stays: fonts and colors aren't built on every redraw.
    @MainActor
    static func cached(theme: Theme, typography: Typography, tone: Tone) -> MarkdownStyle {
        if let last = kept[tone], last.theme == theme, last.typography == typography { return last }
        let style = MarkdownStyle(theme: theme, typography: typography, tone: tone)
        kept[tone] = style
        return style
    }
}

extension CodeBlockLook {
    @MainActor private static var last: CodeBlockLook?

    /// The look for a theme, built once while the theme stays.
    @MainActor
    static func cached(theme: Theme, typography: Typography) -> CodeBlockLook {
        if let last, last.theme == theme, last.code.typography == typography { return last }
        let look = CodeBlockLook(theme: theme, typography: typography)
        last = look
        return look
    }
}

/// Asks the core to highlight code, and what it kept: `Store.highlight` and `Store.cachedHighlight`.
struct CodeHighlighter {
    let cached: @MainActor (_ language: String?, _ code: String) async -> HighlightedCode?
    let highlight: @MainActor (_ language: String?, _ code: String) async throws -> HighlightedCode

    @MainActor
    init(_ store: Store) {
        cached = { [weak store] language, code in await store?.cachedHighlight(language: language, code: code) }
        highlight = { [weak store] language, code in
            guard let store else { throw CancellationError() }
            return try await store.highlight(language: language, code: code)
        }
    }
}
