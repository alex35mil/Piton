import QuartzCore
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

// The theme's shapes for views drawn without SwiftUI (the conversation's native rows): a card, a badge, and a banner as
// layers, from the same tokens and the same path as `pitonShape` and `PitonCard`.

/// A surface in the theme's shape: filled, outlined inside its edge (as `pitonShape`'s `strokeBorder`), and, for a
/// card, a marker bar at its leading edge. Its frame is set by its owner.
@MainActor
final class NativeSurface {
    let fill = CAShapeLayer()
    let outline = CAShapeLayer()
    let marker = CALayer()

    init() {
        outline.fillColor = nil
        marker.isHidden = true
    }

    func install(in layer: CALayer) {
        layer.addSublayer(fill)
        layer.addSublayer(outline)
        layer.addSublayer(marker)
    }

    /// Draws it in `rect` at corner `size`: `fill` and `border` (the hairline when nil), and the marker at `marker` in
    /// `markerColor` when given. Nil `rect` hides it.
    func show(
        _ rect: CGRect?, corner: CornerSize, style: RowStyle, fill fillColor: PlatformColor, border: PlatformColor?,
        borderWidth: CGFloat? = nil, marker markerRect: CGRect? = nil, markerColor: PlatformColor? = nil
    ) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        guard let rect else {
            fill.isHidden = true
            outline.isHidden = true
            marker.isHidden = true
            return
        }
        fill.isHidden = false
        outline.isHidden = false
        let shape = PitonShape(corner, in: style.theme)
        let width = borderWidth ?? style.borderWidth
        fill.path = shape.path(in: rect).cgPath
        fill.fillColor = fillColor.cgColor
        outline.path = shape.inset(by: width / 2).path(in: rect).cgPath
        outline.strokeColor = (border ?? style.hairline).cgColor
        outline.lineWidth = width
        if let markerRect, let markerColor {
            marker.isHidden = false
            marker.frame = markerRect
            marker.backgroundColor = markerColor.cgColor
        } else {
            marker.isHidden = true
        }
    }
}

/// A short label in a role's color on its tint (`PitonBadge`), drawn: its text in the label font, uppercase and tracked.
@MainActor
enum NativeBadge {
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
enum NativeBanner {
    /// The icon's side: the callout's size.
    static func icon(_ style: RowStyle) -> CGFloat {
        ceil(style.typography.points(.callout))
    }

    static func text(_ text: String, style: RowStyle) -> NSAttributedString {
        NSAttributedString(string: text, attributes: [.font: style.callout, .foregroundColor: style.text])
    }

    /// The text's width inside a banner `width` wide.
    static func textWidth(_ width: CGFloat, style: RowStyle) -> CGFloat {
        max(width - style.space.m * 2 - icon(style) - style.space.s, 1)
    }

    static func height(_ message: String, width: CGFloat, style: RowStyle) -> CGFloat {
        let text = text(message, style: style)
        return style.height(of: text, width: textWidth(width, style: style)) + style.space.s * 2
    }
}

/// A role's symbol as an image, tinted: what a banner shows before its message.
@MainActor
func roleSymbol(_ role: Role, size: CGFloat, color: PlatformColor) -> PlatformImage? {
    #if os(macOS)
        let config = NSImage.SymbolConfiguration(pointSize: size, weight: .regular)
            .applying(NSImage.SymbolConfiguration(paletteColors: [color]))
        return NSImage(systemSymbolName: role.symbol, accessibilityDescription: nil)?.withSymbolConfiguration(config)
    #else
        let config = UIImage.SymbolConfiguration(pointSize: size, weight: .regular)
        return UIImage(systemName: role.symbol, withConfiguration: config)?.withTintColor(
            color, renderingMode: .alwaysOriginal)
    #endif
}

extension RobotShape {
    /// The robot's path at `side` points, for a layer.
    static func cgPath(side: CGFloat) -> CGPath {
        RobotShape().path(in: CGRect(x: 0, y: 0, width: side, height: side)).cgPath
    }
}
