import CoreText
import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// What the conversation's AppKit and UIKit rows draw with, from the theme, built once per theme: the same fonts, colors,
/// and spacing tokens the SwiftUI components read (`Theme`, `Typography`), as platform values. A theme or font change
/// makes a new one, and the list measures its rows again.
///
/// Its colors are the theme's palette, fixed (`Theme.resolvedPlatformColor`), not adapting: the rows set layers' colors
/// from them (`.cgColor`), which resolves an adapting color against the appearance current at that moment. That isn't
/// always the window's: when iOS snapshots the app in the background, the list redraws with the new palette's style
/// while its rows still carry the snapshot's appearance. A palette change makes a new style, which redraws every row.
@MainActor
final class RowStyle {
    let theme: Theme
    let typography: Typography
    let markdown: MarkdownStyle
    let pendingMarkdown: MarkdownStyle
    let code: CodeBlockLook

    /// The fonts the rows' lines use, and each one's line height. `dataCaption`: the code voice at the caption size (a
    /// call's path, a run's line); `output`: tool output's (`conversationCode(.output)`); `dataCallout`: a tool's name in
    /// its card.
    let label, caption, footnote, data, callout, dataCallout, output: PlatformFont
    let labelLine, captionLine, footnoteLine, dataLine, calloutLine, dataCalloutLine, outputLine: CGFloat
    /// A glyph button's square (`control.icon.size`) and its symbol (`control.icon.glyph`).
    let glyph: CGFloat
    let glyphSymbol: CGFloat

    let text, secondary, dim, accent, onAccent: PlatformColor
    let raised, base, hairline: PlatformColor
    /// The queue's label and rule while it's paused, and a queued message's dashed border.
    let queuedPaused, queuedBorder: PlatformColor

    let space: Spacing
    /// The room between entries (`ConversationView.entrySpacing`).
    let spacing: CGFloat
    let lineSpacing: CGFloat
    let tracking: CGFloat
    let borderWidth: CGFloat
    let markerWidth: CGFloat
    /// A card's corners (`.l`), a banner's and badge's (`.s`).
    let cardCorner: CGFloat
    let smallCorner: CGFloat
    let cornerStyle: CornerStyle
    let tintOpacity: Double
    let glow: Double

    init(theme: Theme, typography: Typography) {
        self.theme = theme
        self.typography = typography
        markdown = MarkdownStyle.cached(theme: theme, typography: typography, tone: .primary)
        pendingMarkdown = MarkdownStyle.cached(theme: theme, typography: typography, tone: .pending)
        code = CodeBlockLook.cached(theme: theme, typography: typography)
        label = typography.platformData(.label)
        caption = typography.platformData(.caption)
        footnote = typography.platformContent(.footnote)
        data = typography.platformData(.footnote)
        callout = typography.platformContent(.callout)
        dataCallout = typography.platformData(.callout)
        output = typography.platformData(.conversationCode(.output))
        dataCalloutLine = Self.lineHeight(dataCallout)
        outputLine = Self.lineHeight(output)
        glyph = theme.control.iconSize
        glyphSymbol = theme.control.iconGlyph
        labelLine = Self.lineHeight(label)
        captionLine = Self.lineHeight(caption)
        footnoteLine = Self.lineHeight(footnote)
        dataLine = Self.lineHeight(data)
        calloutLine = Self.lineHeight(callout)
        text = theme.resolvedPlatformColor("color.text.primary")
        secondary = theme.resolvedPlatformColor("color.text.secondary")
        dim = theme.resolvedPlatformColor("color.text.tertiary")
        accent = theme.resolvedPlatformColor("color.accent.fg")
        onAccent = theme.resolvedPlatformColor("color.accent.on-fill")
        raised = theme.resolvedPlatformColor("color.surface.raised")
        base = theme.resolvedPlatformColor("color.surface.base")
        hairline = theme.resolvedPlatformColor("color.border")
        queuedPaused = theme.resolvedPlatformColor("queued.paused.color")
        queuedBorder = theme.resolvedPlatformColor("queued.border.color")
        space = theme.space
        spacing = ConversationView.entrySpacing
        lineSpacing = theme.lineSpacing
        tracking = theme.labelTracking
        borderWidth = theme.borderWidth
        markerWidth = theme.markerWidth
        cardCorner = theme.corner(.l)
        smallCorner = theme.corner(.s)
        cornerStyle = theme.cornerStyle
        tintOpacity = theme.number("tint.opacity")
        glow = theme.glow
    }

    /// A role's foreground color.
    func color(_ role: Role) -> PlatformColor {
        switch role {
        case .accent: accent
        case .success: theme.resolvedPlatformColor("color.success.fg")
        case .info: theme.resolvedPlatformColor("color.info.fg")
        case .warning: theme.resolvedPlatformColor("color.warning.fg")
        case .danger: theme.resolvedPlatformColor("color.danger.fg")
        case .quiet: secondary
        }
    }

    /// A role's tint, behind a badge or a banner (`Role.tint`).
    func tint(_ role: Role) -> PlatformColor {
        color(role).withAlphaComponent(tintOpacity)
    }

    /// A section label's text: uppercase, in the label font, tracked (`SectionLabel`).
    func sectionLabel(_ text: String, color: PlatformColor? = nil) -> NSAttributedString {
        NSAttributedString(
            string: text.uppercased(),
            attributes: [.font: label, .foregroundColor: color ?? dim, .kern: tracking])
    }

    /// A line of text in `font` and `color`.
    func line(_ text: String, font: PlatformFont, color: PlatformColor) -> NSAttributedString {
        NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: color])
    }

    /// The time since `since`, at the right edge of the fixed room its line gives it (`LineItem.elapsed`). The text
    /// carries the alignment: a label draws an attributed text by the text's own paragraph style, not the label's.
    static func elapsed(since: Int64, now: Date, font: PlatformFont, color: PlatformColor) -> NSAttributedString {
        let paragraph = NSMutableParagraphStyle()
        paragraph.alignment = .right
        paragraph.lineBreakMode = .byClipping
        return NSAttributedString(
            string: Durations.human(milliseconds: Int64(now.timeIntervalSince1970 * 1000) - since),
            attributes: [.font: font, .foregroundColor: color, .paragraphStyle: paragraph])
    }

    /// The height `text` takes `width` wide, at most `lines` lines.
    func height(of text: NSAttributedString, width: CGFloat, lines: Int = 0) -> CGFloat {
        guard text.length > 0, width > 0 else { return 0 }
        let rect = Self.labelLines(text).boundingRect(
            with: CGSize(width: width, height: .greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
        let height = ceil(rect.height)
        guard lines > 0, let font = text.attribute(.font, at: 0, effectiveRange: nil) as? PlatformFont else {
            return height
        }
        return min(height, ceil(Self.lineHeight(font) * CGFloat(lines)))
    }

    /// The width `text` takes on one line.
    func width(of text: NSAttributedString) -> CGFloat {
        ceil(text.size().width)
    }

    /// One line's height in `font`, as a label (`NSTextField`, SwiftUI's `Text`) takes it: its ascender rounded, its
    /// descender rounded up. TextKit's line is up to a point shorter at some sizes; a line of labels is a label's height.
    nonisolated static func lineHeight(_ font: PlatformFont) -> CGFloat {
        font.ascender.rounded() + ceil(-font.descender) + ceil(font.leading)
    }

    /// `text` with each line as tall as a label's (`lineHeight`), not TextKit's own: text measured or drawn this way is
    /// as tall as the SwiftUI `Text` it replaces.
    nonisolated static func labelLines(_ text: NSAttributedString) -> NSAttributedString {
        let lined = NSMutableAttributedString(attributedString: text)
        var runs: [(range: NSRange, line: CGFloat)] = []
        text.enumerateAttribute(.font, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            guard let font = value as? PlatformFont else { return }
            runs.append((range, lineHeight(font)))
        }
        for (range, line) in runs {
            let paragraph =
                (text.attribute(.paragraphStyle, at: range.location, effectiveRange: nil) as? NSParagraphStyle)?
                .mutableCopy() as? NSMutableParagraphStyle ?? NSMutableParagraphStyle()
            paragraph.minimumLineHeight = max(paragraph.minimumLineHeight, line)
            lined.addAttribute(.paragraphStyle, value: paragraph, range: range)
        }
        return lined
    }

    private static var last: RowStyle?

    /// The style for a theme, built once while the theme stays.
    static func cached(theme: Theme, typography: Typography) -> RowStyle {
        if let last, last.theme == theme, last.typography == typography { return last }
        let style = RowStyle(theme: theme, typography: typography)
        last = style
        return style
    }
}
