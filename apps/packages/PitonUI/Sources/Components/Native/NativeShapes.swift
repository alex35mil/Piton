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

    func remove() {
        fill.removeFromSuperlayer()
        outline.removeFromSuperlayer()
        marker.removeFromSuperlayer()
    }

    /// Draws it in `rect` at corner `size` (square when nil: a tool's output box, a rule): `fill` and `border` (the
    /// hairline when nil), dashed by the theme's dash when `dashed`, and the marker at `marker` in `markerColor` when
    /// given, all at `opacity`. Nil `rect` hides it.
    func show(
        _ rect: CGRect?, corner: CornerSize?, style: RowStyle, fill fillColor: PlatformColor, border: PlatformColor?,
        borderWidth: CGFloat? = nil, dashed: Bool = false, squareLeading: Bool = false,
        marker markerRect: CGRect? = nil,
        markerColor: PlatformColor? = nil, opacity: CGFloat = 1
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
        let width = borderWidth ?? style.borderWidth
        if let corner {
            let shaped = PitonShape(corner, in: style.theme)
            let shape = squareLeading ? shaped.squaredLeading() : shaped
            fill.path = shape.path(in: rect).cgPath
            outline.path = shape.inset(by: width / 2).path(in: rect).cgPath
        } else {
            fill.path = CGPath(rect: rect, transform: nil)
            outline.path = CGPath(rect: rect.insetBy(dx: width / 2, dy: width / 2), transform: nil)
        }
        fill.fillColor = fillColor.cgColor
        outline.strokeColor = (border ?? style.hairline).cgColor
        outline.lineWidth = width
        let dash = style.theme.length("queued.border.dash")
        outline.lineDashPattern = dashed ? [NSNumber(value: Double(dash)), NSNumber(value: Double(dash))] : nil
        fill.opacity = Float(opacity)
        outline.opacity = Float(opacity)
        marker.opacity = Float(opacity)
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
}

/// A message's images (`ImageStrip`), measured: 8 pt above, the count's line (its symbol and "N images" in the
/// caption's data font, as SwiftUI's `Label` draws them), 6 pt, and the 120 pt thumbnails.
@MainActor
enum NativeImageStrip {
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
enum NativeOutlineButton {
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

/// A role's symbol as an image, tinted: what a banner shows before its message.
@MainActor
func roleSymbol(_ role: Role, size: CGFloat, color: PlatformColor) -> PlatformImage? {
    symbolImage(role.symbol, size: size, color: color)
}

/// A system symbol at `size` points and `weight` in `color`: made once, then kept (a row draws the same few symbols
/// over and over, and making one costs more than drawing it).
@MainActor
func symbolImage(_ name: String, size: CGFloat, color: PlatformColor, weight: SymbolWeight = .regular)
    -> PlatformImage?
{
    let key = SymbolKey(name: name, size: size, color: color, weight: weight)
    if let kept = SymbolKey.made[key] { return kept }
    let made = makeSymbolImage(name, size: size, color: color, weight: weight)
    // A theme change brings new colors: the kept symbols start again past a bound, rather than growing for good.
    if SymbolKey.made.count > 512 { SymbolKey.made = [:] }
    SymbolKey.made[key] = made
    return made
}

/// What a symbol image is made from.
private struct SymbolKey: Hashable {
    let name: String
    let size: CGFloat
    let color: PlatformColor
    let weight: SymbolWeight

    @MainActor static var made: [SymbolKey: PlatformImage?] = [:]
}

@MainActor
private func makeSymbolImage(_ name: String, size: CGFloat, color: PlatformColor, weight: SymbolWeight)
    -> PlatformImage?
{
    #if os(macOS)
        // Medium scale, as SwiftUI's `Image(systemName:)` draws at a font size.
        let config = NSImage.SymbolConfiguration(pointSize: size, weight: weight.platform, scale: .medium)
            .applying(NSImage.SymbolConfiguration(paletteColors: [color]))
        return NSImage(systemSymbolName: name, accessibilityDescription: nil)?.withSymbolConfiguration(config)
    #else
        let config = UIImage.SymbolConfiguration(pointSize: size, weight: weight.platform, scale: .medium)
        return UIImage(systemName: name, withConfiguration: config)?.withTintColor(
            color, renderingMode: .alwaysOriginal)
    #endif
}

/// A symbol's stroke weight, as the SwiftUI views set it.
enum SymbolWeight {
    case regular, semibold

    #if os(macOS)
        var platform: NSFont.Weight {
            switch self {
            case .regular: .regular
            case .semibold: .semibold
            }
        }
    #else
        var platform: UIImage.SymbolWeight {
            switch self {
            case .regular: .regular
            case .semibold: .semibold
            }
        }
    #endif
}

extension RobotShape {
    /// The robot's path at `side` points, for a layer.
    static func cgPath(side: CGFloat) -> CGPath {
        RobotShape().path(in: CGRect(x: 0, y: 0, width: side, height: side)).cgPath
    }
}
