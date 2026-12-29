import Foundation
import PitonKit
import SwiftUI
import UniformTypeIdentifiers

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

// A message's text in a prompt text view: a reference is a chip, one character there (`pitonChip`).
extension MessageText {
    /// What a chip's character is in the text view.
    static let chip = "\u{FFFC}"

    /// What `range` of a prompt text view's text has.
    init(of text: NSAttributedString, in range: NSRange) {
        var parts: [Part] = []
        let string = text.string as NSString
        text.enumerateAttribute(.pitonChip, in: range) { value, range, _ in
            // Equal chips side by side are one range.
            let texts = string.substring(with: range).components(separatedBy: Self.chip)
            for (index, text) in texts.enumerated() {
                if index > 0, let reference = value as? Reference { parts.append(.reference(reference)) }
                parts.append(.text(text))
            }
        }
        self.init(parts)
    }

    /// All of a prompt text view's text.
    init(of text: NSAttributedString) { self.init(of: text, in: NSRange(location: 0, length: text.length)) }

    /// The text as a prompt text view has it.
    @MainActor
    func attributed(_ style: PromptTextStyle) -> NSAttributedString {
        let result = NSMutableAttributedString()
        for part in parts {
            switch part {
            case .text(let text): result.append(NSAttributedString(string: text, attributes: style.attributes))
            case .reference(let reference):
                var attributes = style.attributes
                attributes[.pitonChip] = reference
                attributes[.attachment] = style.attachment(reference)
                result.append(NSAttributedString(string: Self.chip, attributes: attributes))
            }
        }
        return result
    }

    /// It as it completes what's typed at `caret` in `text`: with a space after it, unless one follows.
    func completing(_ text: NSAttributedString, at caret: Int) -> MessageText {
        let rest = (text.string as NSString).substring(from: caret)
        return rest.first?.isWhitespace == true ? self : MessageText(parts + [.text(" ")])
    }

    // MARK: The pasteboard

    /// A pasted or dropped text: a chip when it's long.
    init(pasted text: String) {
        self.init([Paste(long: text).map { .reference(.paste($0)) } ?? .text(text)])
    }

    /// A copy with its references, for another prompt box: beside the plain text every app reads.
    static let pasteboardType = "com.alex35mil.piton.message-text"

    var encoded: Data? { try? JSONEncoder().encode(self) }

    /// What was copied from a prompt box; nil when `data` isn't that.
    init?(copied data: Data?) {
        guard let data, let text = try? JSONDecoder().decode(MessageText.self, from: data) else { return nil }
        self = text
    }
}

extension NSAttributedString.Key {
    /// The reference a character of a prompt's text is a chip for (`Reference`).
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
        let styled = MessageText(of: text).attributed(self)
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
                && string.substring(with: range).allSatisfy { String($0) == MessageText.chip }
            if !isChip, found.keys.contains(where: { !Self.own.contains($0) }) { foreign.append(range) }
        }
        for range in foreign { text.setAttributes(attributes, range: range) }
    }

    /// What plain text has. A character the font lacks is drawn in another, and the system keeps the text's own beside it.
    private static let own: Set<NSAttributedString.Key> = [
        .font, .foregroundColor, .paragraphStyle, NSAttributedString.Key("NSOriginalFont"),
    ]

    // MARK: Chips

    fileprivate func attachment(_ reference: Reference) -> NSTextAttachment {
        let attachment = NSTextAttachment()
        let image = image(reference)
        attachment.image = image
        // Inside the line, so a line with a chip is as tall as one without.
        attachment.bounds = CGRect(
            x: 0, y: font.descender + 1, width: image.size.width, height: image.size.height)
        #if os(macOS)
            image.accessibilityDescription = reference.label
        #else
            attachment.accessibilityLabel = reference.label
        #endif
        return attachment
    }

    /// The chip as it's drawn: its symbol and label in the accent, on its tint, in the theme's shape.
    private func image(_ reference: Reference) -> PlatformImage {
        let accent = theme.resolvedPlatformColor("color.accent.fg")
        let font = theme.typography.platformContent(.callout)
        let label = NSAttributedString(string: reference.label, attributes: [.font: font, .foregroundColor: accent])
        let symbol = symbolImage(reference.systemImage, size: font.pointSize * 0.85, color: accent)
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
