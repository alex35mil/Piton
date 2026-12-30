#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// The marks a text's builder puts on single characters (a list item's marker, quote bars, a table row's lines,
    /// inline code's room, a code line's gutter) cover the whole visible character: an emoji of several UTF-16 units is
    /// drawn as one glyph, never as its parts.
    @MainActor
    struct TextMarksTests {
        /// Two units, a skin tone, a joined family, a flag, and a keycap.
        nonisolated static let emoji = ["👍", "👍🏽", "👨‍👩‍👧", "🇫🇷", "1️⃣"]

        private var theme: Theme { Theme(Theme.builtIn, appearance: .dark) }

        private var style: MarkdownStyle {
            MarkdownStyle(theme: theme, typography: theme.typography, tone: .primary)
        }

        private func markdown(_ text: String) -> NSAttributedString {
            let embeds = MarkdownEmbeds(id: 0, sources: [], openCode: []) { _, _ in
                .init(content: .init(make: { NSView() }, update: { _ in true }), height: 10, unfolded: 10)
            }
            let source = MarkdownText(
                document: MarkdownDocument(text, streaming: false), style: style, embeds: embeds)
            return joined(source.pieces(width: 600))
        }

        private func joined(_ pieces: [TextPiece]) -> NSAttributedString {
            let output = NSMutableAttributedString()
            for piece in pieces { output.append(piece.make()) }
            return output
        }

        /// The range `key` covers from `location`.
        private func range(_ key: NSAttributedString.Key, at location: Int, in text: NSAttributedString) -> NSRange? {
            var range = NSRange()
            let whole = NSRange(location: 0, length: text.length)
            let value = text.attribute(key, at: location, longestEffectiveRange: &range, in: whole)
            return value == nil ? nil : range
        }

        /// How many glyphs `range` of `text` is drawn with.
        private func glyphs(_ range: NSRange, in text: NSAttributedString) -> Int {
            CTLineGetGlyphCount(CTLineCreateWithAttributedString(text.attributedSubstring(from: range)))
        }

        /// `emoji`'s one place in `text`, checked to be marked whole with `key` and drawn as one glyph.
        private func expectWhole(_ emoji: String, _ key: NSAttributedString.Key, in text: NSAttributedString) {
            let place = (text.string as NSString).range(of: emoji)
            #expect(place.length == emoji.utf16.count, "\(emoji) is in the text as written")
            guard place.length > 0 else { return }
            #expect(range(key, at: place.location, in: text) == place)
            #expect(glyphs(place, in: text) == 1)
        }

        @Test(arguments: emoji)
        func aListItemsMarker(emoji: String) throws {
            let text = markdown("1. yes\n2. no\n3. \(emoji)")
            #expect(text.string == "yes\nno\n\(emoji)")
            expectWhole(emoji, .pitonParagraph, in: text)
            let place = (text.string as NSString).range(of: emoji)
            let decoration = try #require(
                text.attribute(.pitonParagraph, at: place.location, effectiveRange: nil) as? ParagraphDecoration)
            guard case .text(let label, _) = decoration.marker else {
                Issue.record("the item has no number")
                return
            }
            #expect(label.string == "3.")
        }

        @Test(arguments: emoji)
        func aQuotesBars(emoji: String) {
            expectWhole(emoji, .pitonParagraph, in: markdown("> \(emoji) quoted"))
        }

        @Test(arguments: emoji)
        func aTableRowsLines(emoji: String) {
            expectWhole(emoji, .pitonParagraph, in: markdown("| a | b |\n| --- | --- |\n| \(emoji) | c |"))
        }

        @Test(arguments: emoji)
        func theRoomBeforeInlineCode(emoji: String) {
            expectWhole(emoji, .kern, in: markdown("so \(emoji)`code` it is"))
        }

        @Test(arguments: emoji)
        func theRoomAfterInlineCode(emoji: String) {
            expectWhole(emoji, .kern, in: markdown("so `code \(emoji)` it is"))
        }

        /// The room beside inline code is the same after an emoji as after a letter: added once, not per unit.
        @Test(arguments: ["x"] + emoji)
        func inlineCodesRoomIsAddedOnce(character: String) {
            let text = markdown("so \(character)`code` it is")
            let bare = NSMutableAttributedString(attributedString: text)
            bare.removeAttribute(.kern, range: NSRange(location: 0, length: bare.length))
            // Before the code and after it.
            #expect(abs(text.size().width - bare.size().width - style.codeRoom * 4) < 0.01)
        }

        /// A long line goes on under its start only when it's asked to: a change the user approves is read whole.
        @Test func codeWrapsOnlyWhenAsked() throws {
            let long = [CodeRow.line(CodeLine(runs: [CodeRun(text: "let a = 1")], number: .one(1), change: .added))]
            for (wraps, mode) in [(true, NSLineBreakMode.byCharWrapping), (false, .byClipping)] {
                let source = CodeText(
                    rows: long, style: CodeStyle(theme: theme, typography: theme.typography, size: .message(.text)),
                    inset: 0, minWidth: 0, trailing: 0, wraps: wraps)
                let text = joined(source.pieces(width: 600))
                let paragraph = try #require(
                    text.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle)
                #expect(source.wraps == wraps && paragraph.lineBreakMode == mode)
                #expect(paragraph.headIndent == paragraph.firstLineHeadIndent)
            }
        }

        @Test(arguments: emoji)
        func aCodeLinesMark(emoji: String) {
            let lines = ["\(emoji) = 1", "b"].enumerated().map { index, line in
                CodeRow.line(CodeLine(runs: [CodeRun(text: line)], number: .one(index + 1), change: .none))
            }
            let source = CodeText(
                rows: lines, style: CodeStyle(theme: theme, typography: theme.typography, size: .message(.text)),
                inset: 0,
                minWidth: 0, trailing: 0)
            expectWhole(emoji, .pitonCodeLine, in: joined(source.pieces(width: 600)))
        }
    }
#endif
