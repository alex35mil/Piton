import SwiftUI

/// Which side of the view it's about a surface opens on: a window's menu, a bubble, a tooltip.
enum AnchorSide {
    case above, below
}

#if os(macOS)
    /// `rect`, in `view`'s space, in the space a window's menus and tooltips take their anchors in: the window
    /// content's, from its top-left (`windowMenu` reads the window's `.global` frame). The content view is SwiftUI's
    /// host, which is flipped, so converting into it gives that space as it is. Nil when the view isn't in a window.
    @MainActor
    func windowSpaceFrame(of rect: CGRect, in view: NSView) -> CGRect? {
        guard let content = view.window?.contentView else { return nil }
        let frame = view.convert(rect, to: content)
        // A content view that isn't flipped (none today) counts from its bottom-left.
        guard !content.isFlipped else { return frame }
        return CGRect(x: frame.minX, y: content.bounds.height - frame.maxY, width: frame.width, height: frame.height)
    }
#else
    /// `rect`, in `view`'s space, in the space a window's menus and tooltips take their anchors in: the window's
    /// (`.global` on iOS). Nil when the view isn't in a window.
    @MainActor
    func windowSpaceFrame(of rect: CGRect, in view: UIView) -> CGRect? {
        guard view.window != nil else { return nil }
        return view.convert(rect, to: nil)
    }
#endif

/// A rounded rectangle with a pointer at `arrowX` (from its leading edge) toward what it's about: down from its bottom
/// when it's above it, up from its top when it's below. One outline, so a stroke runs around the pointer, never across
/// its base. The rect includes the pointer's height on that side. The shortcut recorder's bubble and tooltips draw it.
struct BubbleShape: Shape {
    let corner: CGFloat
    let arrow: CGSize
    let arrowX: CGFloat
    let side: AnchorSide

    func path(in rect: CGRect) -> Path {
        let top = side == .below ? rect.minY + arrow.height : rect.minY
        let bottom = side == .above ? rect.maxY - arrow.height : rect.maxY
        let (left, right) = (rect.minX, rect.maxX)
        let r = min(corner, (bottom - top) / 2, (right - left) / 2)
        let x = rect.minX + arrowX
        let half = arrow.width / 2
        var path = Path()
        path.move(to: CGPoint(x: left + r, y: top))
        if side == .below {
            path.addLine(to: CGPoint(x: x - half, y: top))
            path.addLine(to: CGPoint(x: x, y: rect.minY))
            path.addLine(to: CGPoint(x: x + half, y: top))
        }
        path.addLine(to: CGPoint(x: right - r, y: top))
        path.addArc(tangent1End: CGPoint(x: right, y: top), tangent2End: CGPoint(x: right, y: top + r), radius: r)
        path.addLine(to: CGPoint(x: right, y: bottom - r))
        path.addArc(tangent1End: CGPoint(x: right, y: bottom), tangent2End: CGPoint(x: right - r, y: bottom), radius: r)
        if side == .above {
            path.addLine(to: CGPoint(x: x + half, y: bottom))
            path.addLine(to: CGPoint(x: x, y: rect.maxY))
            path.addLine(to: CGPoint(x: x - half, y: bottom))
        }
        path.addLine(to: CGPoint(x: left + r, y: bottom))
        path.addArc(tangent1End: CGPoint(x: left, y: bottom), tangent2End: CGPoint(x: left, y: bottom - r), radius: r)
        path.addLine(to: CGPoint(x: left, y: top + r))
        path.addArc(tangent1End: CGPoint(x: left, y: top), tangent2End: CGPoint(x: left + r, y: top), radius: r)
        path.closeSubpath()
        return path
    }
}
