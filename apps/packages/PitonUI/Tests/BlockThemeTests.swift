#if os(macOS)
    import AppKit
    import Mermaid
    import PitonKit
    import Testing

    @testable import PitonUI

    /// A message's code block and diagram block follow the theme: given their content again with a new theme's look (as
    /// the message's text does when the theme changes), they draw their panel in its colors.
    @MainActor
    struct BlockThemeTests {
        private func highlighter() -> CodeHighlighter {
            CodeHighlighter(
                Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    unsent: .memory))
        }

        private func look(_ appearance: Appearance) -> CodeBlockLook {
            let theme = Theme(Theme.builtIn, appearance: appearance)
            return CodeBlockLook(theme: theme, typography: theme.typography)
        }

        private func drawn(_ view: NSView) throws -> NSBitmapImageRep {
            view.layoutSubtreeIfNeeded()
            let rep = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: rep)
            return rep
        }

        /// The color the view draws at a point inside its panel, below the header.
        private func panel(_ view: NSView) throws -> NSColor {
            try #require(drawn(view).colorAt(x: Int(view.bounds.width) - 6, y: Int(view.bounds.height) - 6))
        }

        @Test(arguments: [Appearance.dark, .light]) func aCodeBlockIsOutlined(_ appearance: Appearance) throws {
            let code = MarkdownCode(language: "swift", code: "let a = 1\nlet b = 2", closed: true)
            let look = look(appearance)
            let block = CodeBlockView(code: code, look: look, highlighter: highlighter())
            block.frame = CGRect(x: 0, y: 0, width: 300, height: look.height(code, width: 300))
            let rep = try drawn(block)
            // Between its corners, beside the code.
            let y = rep.pixelsHigh * 2 / 3
            let inside = try #require(rep.colorAt(x: rep.pixelsWide - 12, y: y))
            for x in [0, rep.pixelsWide - 1] {
                #expect(try #require(rep.colorAt(x: x, y: y)) != inside, "an outline at x \(x)")
            }
            let middle = rep.pixelsWide / 2
            for y in [0, rep.pixelsHigh - 1] {
                #expect(try #require(rep.colorAt(x: middle, y: y)) != inside, "an outline at y \(y)")
            }
        }

        @Test func aCodeBlockDrawsTheNewThemesPanel() throws {
            let code = MarkdownCode(language: "swift", code: "let a = 1", closed: true)
            let dark = look(.dark)
            let light = look(.light)
            #expect(dark != light)
            let block = CodeBlockView(code: code, look: dark, highlighter: highlighter())
            block.frame = CGRect(x: 0, y: 0, width: 300, height: dark.height(code, width: 300))
            let before = try panel(block)
            block.show(code, look: light)
            let after = try panel(block)
            #expect(before != after, "drawn in the light theme's panel color")
        }

        @Test func aDiagramBlockDrawsTheNewThemesPanel() throws {
            let diagram = MarkdownDiagram(source: "graph LR\n A --> B")
            // Transparent, as the message's diagrams are (`DiagramLook`): the block's panel shows through.
            let drawn = try MermaidDiagram(
                source: diagram.source,
                theme: DiagramTheme(background: .black, foreground: .white, transparent: true))
            let dark = look(.dark)
            let light = look(.light)
            let block = DiagramBlockView(
                diagram: diagram, drawn: drawn, page: .drawing, look: dark, highlighter: highlighter(),
                actions: .init(open: .none, show: { _ in }))
            block.frame = CGRect(
                x: 0, y: 0, width: 300,
                height: DiagramBlockView.height(diagram, drawn: drawn, page: .drawing, width: 300, look: dark))
            let before = try panel(block)
            block.show(diagram, drawn: drawn, page: .drawing, look: light)
            let after = try panel(block)
            #expect(before != after, "drawn in the light theme's panel color: \(before) then \(after)")
        }
    }
#endif
