import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A short label in a role's color on its tint (`PitonBadge`), drawn: its text in the label font, uppercase and tracked.
@MainActor
enum BadgeMeasure {
    /// The badge's text.
    static func text(_ text: String, role: Role, style: RowStyle) -> NSAttributedString {
        NSAttributedString(
            string: text.uppercased(),
            attributes: [.font: style.label, .foregroundColor: style.color(role), .kern: style.tracking / 2])
    }

    /// Its room around the text: the label size's 6 and 2 pt.
    static func padding(_ style: RowStyle) -> CGSize {
        CGSize(width: style.space.xs + 2, height: 2)
    }

    static func height(_ style: RowStyle) -> CGFloat {
        style.labelLine + padding(style).height * 2
    }

    static func width(_ text: NSAttributedString, style: RowStyle) -> CGFloat {
        style.width(of: text) + padding(style).width * 2
    }
}

/// A message in the conversation as a row (`PitonBanner`'s `.row` style): the role's icon, the message in callout text,
/// the role's tint, and a marker its full height.
@MainActor
enum BannerMeasure {
    /// The icon's side: the callout's size.
    static func icon(_ style: RowStyle) -> CGFloat {
        ceil(style.typography.points(.callout))
    }

    static func text(_ text: String, style: RowStyle) -> NSAttributedString {
        NSAttributedString(string: text, attributes: [.font: style.callout, .foregroundColor: style.text])
    }
}

/// A message's images (`ImageStrip`), measured: 8 pt above, the count's line (its symbol and "N images" in the
/// caption's data font, as SwiftUI's `Label` draws them), 6 pt, and the 120 pt thumbnails.
@MainActor
enum ImageStripMeasure {
    static let thumbnail = CGSize(width: 160, height: 120)
    /// The count's symbol.
    static let symbol = "photo.on.rectangle.angled"

    static func height(_ style: RowStyle) -> CGFloat {
        8 + countLine(style) + 6 + thumbnail.height
    }

    /// The count line's height, as SwiftUI's `Label` lays out its symbol and text: a point taller than either alone (its
    /// text and its symbol are each the caption's line; measured, `Label` at the caption's data size: 16 pt, its parts 15).
    static func countLine(_ style: RowStyle) -> CGFloat {
        let icon = symbolImage(symbol, size: style.caption.pointSize, color: style.dim)
        return max(style.captionLine, ceil(icon?.size.height ?? 0)) + 1
    }

    static func count(_ images: Int, style: RowStyle) -> NSAttributedString {
        style.line(images == 1 ? "1 image" : "\(images) images", font: style.caption, color: style.dim)
    }
}

/// A Piton outline button (`PitonButton(.outline)`), measured: its title upper case in the caption's data font,
/// tracked, with the control's padding.
@MainActor
enum OutlineButtonMeasure {
    static func title(_ title: String, role: Role, style: RowStyle) -> NSAttributedString {
        NSAttributedString(
            string: title.uppercased(),
            attributes: [
                .font: style.caption, .foregroundColor: style.color(role), .kern: style.theme.control.tracking,
            ])
    }

    static func size(_ title: String, style: RowStyle) -> CGSize {
        let control = style.theme.control
        let text = Self.title(title, role: .accent, style: style)
        return CGSize(
            width: ceil(style.width(of: text) + control.paddingH * 2),
            height: ceil(style.captionLine + control.paddingV * 2))
    }
}
