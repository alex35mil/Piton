import Foundation
import PitonKit
import SwiftUI
import UniformTypeIdentifiers

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Something in a prompt's text shown as one character: a symbol and a label, standing for `text`, which is what a copy
/// gives other apps and what the draft has in its place.
struct PromptChip: Codable, Hashable, Sendable {
    let label: String
    let systemImage: String
    let text: String
}

/// A piece of a prompt's text.
enum PromptRun: Codable, Hashable, Sendable {
    case text(String)
    case chip(PromptChip)

    /// What a chip's character is in the text view.
    private static let object = "\u{FFFC}"

    /// The runs of `range` in a prompt text view's text.
    static func runs(of text: NSAttributedString, in range: NSRange) -> [PromptRun] {
        var runs: [PromptRun] = []
        let string = text.string as NSString
        text.enumerateAttribute(.pitonChip, in: range) { value, range, _ in
            // Equal chips side by side are one range.
            let parts = string.substring(with: range).components(separatedBy: object)
            for (index, part) in parts.enumerated() {
                if index > 0, let chip = value as? PromptChip { runs.append(.chip(chip)) }
                if !part.isEmpty { runs.append(.text(part)) }
            }
        }
        return runs
    }

    /// The runs as plain text: each chip as the text it stands for.
    static func plain(_ runs: [PromptRun]) -> String {
        runs.map { run in
            switch run {
            case .text(let text): text
            case .chip(let chip): chip.text
            }
        }.joined()
    }

    /// The runs as a prompt text view has them.
    @MainActor
    static func attributed(_ runs: [PromptRun], style: PromptTextStyle) -> NSAttributedString {
        let result = NSMutableAttributedString()
        for run in runs {
            switch run {
            case .text(let text): result.append(NSAttributedString(string: text, attributes: style.attributes))
            case .chip(let chip):
                var attributes = style.attributes
                attributes[.pitonChip] = chip
                attributes[.attachment] = style.attachment(chip)
                result.append(NSAttributedString(string: object, attributes: attributes))
            }
        }
        return result
    }

    /// `word` as it completes what's typed at `caret` in `text`: with a space after it, unless one follows.
    static func completion(_ word: String, before text: NSAttributedString, at caret: Int) -> String {
        let rest = (text.string as NSString).substring(from: caret)
        return rest.first?.isWhitespace == true ? word : word + " "
    }

    // MARK: The pasteboard

    /// The runs of a copy, for another prompt box: beside the plain text every app reads.
    static let pasteboardType = "com.alex35mil.piton.prompt-runs"

    static func encoded(_ runs: [PromptRun]) -> Data? { try? JSONEncoder().encode(runs) }

    /// The runs copied from a prompt box; nil when `data` isn't that.
    static func decoded(_ data: Data?) -> [PromptRun]? {
        data.flatMap { try? JSONDecoder().decode([PromptRun].self, from: $0) }
    }
}

extension NSAttributedString.Key {
    /// The chip a character of a prompt's text is (`PromptChip`).
    static let pitonChip = NSAttributedString.Key("piton.chip")
}

/// What a prompt text view draws with.
@MainActor
struct PromptTextStyle: Equatable {
    let theme: Theme
    let state: PromptState

    var font: PlatformFont { theme.typography.platformContent() }
    var caret: PlatformColor { theme.platformColor("color.accent.fg") }

    var color: PlatformColor {
        switch state {
        case .enabled: theme.platformColor("color.text.primary")
        case .disabled: theme.platformColor("color.text.tertiary")
        }
    }

    /// The room under each line, the last one's included in the view's height.
    var lineSpacing: CGFloat {
        #if os(macOS)
            let line = ceil(font.ascender - font.descender + font.leading)
            return max(line - floor(font.ascender) - floor(-font.descender) - font.leading, 0)
        #else
            return 0
        #endif
    }

    var attributes: [NSAttributedString.Key: Any] {
        #if os(macOS)
            // TextKit 2 rounds a line's ascent and descent down, so its lines sit closer than SwiftUI's fields have them. The
            // rest goes under the line: over it, what's typed would be lower than the placeholder it replaces.
            let paragraph = NSMutableParagraphStyle()
            paragraph.lineSpacing = lineSpacing
            return [.font: font, .foregroundColor: color, .paragraphStyle: paragraph]
        #else
            return [.font: font, .foregroundColor: color]
        #endif
    }

    /// Puts all of `text` in this style, its chips drawn again; `text` keeps its characters.
    func apply(to text: NSMutableAttributedString) {
        let range = NSRange(location: 0, length: text.length)
        let styled = PromptRun.attributed(PromptRun.runs(of: text, in: range), style: self)
        guard styled.length == text.length else { return text.setAttributes(attributes, range: range) }
        styled.enumerateAttributes(in: range) { attributes, range, _ in text.setAttributes(attributes, range: range) }
    }

    /// Takes styling that came with a text (or that typing took over from a chip beside it) out of `text`.
    func clean(_ text: NSMutableAttributedString) {
        let string = text.string as NSString
        var foreign: [NSRange] = []
        text.enumerateAttributes(in: NSRange(location: 0, length: text.length)) { found, range, _ in
            let isChip =
                found[.pitonChip] != nil && found[.attachment] != nil
                && string.substring(with: range).allSatisfy { $0 == "\u{FFFC}" }
            if !isChip, found.keys.contains(where: { !Self.own.contains($0) }) { foreign.append(range) }
        }
        for range in foreign { text.setAttributes(attributes, range: range) }
    }

    /// What plain text has. A character the font lacks is drawn in another, and the system keeps the text's own beside it.
    private static let own: Set<NSAttributedString.Key> = [
        .font, .foregroundColor, .paragraphStyle, NSAttributedString.Key("NSOriginalFont"),
    ]

    // MARK: Chips

    fileprivate func attachment(_ chip: PromptChip) -> NSTextAttachment {
        let attachment = NSTextAttachment()
        let image = image(chip)
        attachment.image = image
        // Inside the line, so a line with a chip is as tall as one without.
        attachment.bounds = CGRect(
            x: 0, y: font.descender + 1, width: image.size.width, height: image.size.height)
        #if os(macOS)
            image.accessibilityDescription = chip.label
        #else
            attachment.accessibilityLabel = chip.label
        #endif
        return attachment
    }

    /// The chip as it's drawn: its symbol and label in the accent, on its tint, in the theme's shape.
    private func image(_ chip: PromptChip) -> PlatformImage {
        let accent = theme.resolvedPlatformColor("color.accent.fg")
        let font = theme.typography.platformContent(.callout)
        let label = NSAttributedString(string: chip.label, attributes: [.font: font, .foregroundColor: accent])
        let symbol = symbolImage(chip.systemImage, size: font.pointSize * 0.85, color: accent)
        let height = floor(self.font.ascender - self.font.descender) - 2
        let padding = theme.space.xs
        let symbolRoom = symbol.map { $0.size.width + padding } ?? 0
        let text = label.size()
        // The room on its sides is part of it: a chip next to a word, or another chip, doesn't touch it.
        let gap: CGFloat = 1
        let size = CGSize(width: ceil(text.width + symbolRoom + (padding + gap) * 2), height: height)
        let shape = PitonShape(.s, in: theme)
            .path(in: CGRect(x: gap, y: 0, width: size.width - gap * 2, height: height)).cgPath
        let fill = accent.withAlphaComponent(theme.number("tint.opacity")).cgColor
        return PlatformImage.drawn(size) { context in
            context.addPath(shape)
            context.setFillColor(fill)
            context.fillPath()
            if let symbol {
                symbol.draw(
                    in: CGRect(
                        x: gap + padding, y: (height - symbol.size.height) / 2, width: symbol.size.width,
                        height: symbol.size.height))
            }
            label.draw(at: CGPoint(x: gap + padding + symbolRoom, y: (height - text.height) / 2))
        }
    }
}

extension PlatformImage {
    /// An image `draw` makes, from its top-left corner, sharp at any scale.
    fileprivate static func drawn(_ size: CGSize, _ draw: @escaping (CGContext) -> Void) -> PlatformImage {
        #if os(macOS)
            NSImage(size: size, flipped: true) { _ in
                guard let context = NSGraphicsContext.current?.cgContext else { return false }
                draw(context)
                return true
            }
        #else
            UIGraphicsImageRenderer(size: size).image { draw($0.cgContext) }
        #endif
    }
}
