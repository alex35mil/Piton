import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

// The theme's shapes for the conversation's AppKit and UIKit rows: a card, a badge, and a banner as layers, from the
// same tokens and the same path as `pitonShape` and `PitonCard`.

/// A surface in the theme's shape: filled, outlined inside its edge (as `pitonShape`'s `strokeBorder`), and, for a
/// card, a marker bar at its leading edge. Its frame is set by its owner.
@MainActor
final class RowSurface {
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
