#if os(macOS)
    import AppKit
    import PitonKit
    import Testing

    @testable import PitonUI

    /// The light along a working block's bottom stays inside the block's outline and follows its corners.
    @MainActor
    struct EdgeLightTests {
        private final class Canvas: NSView {
            override var isFlipped: Bool { true }
        }

        private let card = CGRect(x: 10, y: 20, width: 200, height: 60)

        private func outline(_ style: CornerStyle) -> CGPath {
            let base = ResolvedTheme.builtIn
            let tokens = base.tokens.merging(["shape.corner": .name(style.token)]) { $1 }
            let theme = Theme(
                ResolvedTheme(
                    theme: base.theme, name: base.name, mode: base.mode, tokens: tokens, light: base.light,
                    dark: base.dark), appearance: .dark)
            return PitonShape(radius: 9, in: theme).path(in: card).cgPath
        }

        @Test func roundCornersCurveTheLightUpBothSides() {
            let edge = outline(.round).bottomEdge(thickness: 1)
            #expect(edge.contains(CGPoint(x: 110, y: 79.5)), "along the bottom")
            #expect(!edge.contains(CGPoint(x: 110, y: 78.5)), "one point deep")
            #expect(!edge.contains(CGPoint(x: 10.5, y: 79.5)), "outside the leading corner")
            #expect(!edge.contains(CGPoint(x: 209.5, y: 79.5)), "outside the trailing corner")
            let box = edge.boundingBoxOfPath
            #expect(box.minY < 75 && box.minY > 60, "up the corners, not the sides: \(box)")
            #expect(box.minX < 11 && box.maxX > 209, "to the sides: \(box)")
        }

        @Test func aCutCornerSlantsTheLightAndASquareOneKeepsItStraight() {
            let edge = outline(.chamfer).bottomEdge(thickness: 1)
            #expect(!edge.contains(CGPoint(x: 10.5, y: 79.5)), "outside the cut")
            // Halfway along the cut, from (10, 71) to (19, 80).
            #expect(edge.contains(CGPoint(x: 14.5, y: 75)), "along the cut")
            #expect(edge.contains(CGPoint(x: 209.5, y: 79.5)), "to the end of the square corner")
            #expect(!edge.contains(CGPoint(x: 209.5, y: 77)), "not up its side")
        }

        /// A theme can set the border width to 0: there's no edge to light.
        @Test func noThicknessShowsNoLight() {
            let light = EdgeLightView()
            light.follow(bottomOf: outline(.round), thickness: 1)
            #expect(!light.frame.isEmpty)
            light.follow(bottomOf: outline(.round), thickness: 0)
            #expect(light.frame == .zero)
        }

        /// Drawn: the light is where the outline's bottom is, not mirrored in its view. An ellipse, so the edge curves
        /// under the resting light in the middle.
        @Test func theLightIsDrawnAlongTheOutline() throws {
            let canvas = Canvas(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
            canvas.wantsLayer = true
            let light = EdgeLightView()
            canvas.addSubview(light)
            light.follow(bottomOf: CGPath(ellipseIn: canvas.bounds, transform: nil), thickness: 6)
            light.update(color: CGColor(srgbRed: 1, green: 0, blue: 0, alpha: 1), animated: false)
            canvas.layoutSubtreeIfNeeded()
            let rep = try #require(canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds))
            canvas.cacheDisplay(in: canvas.bounds, to: rep)
            let scale = rep.pixelsWide / 100
            let alpha = { (x: Int, y: Int) in rep.colorAt(x: x * scale, y: y * scale)?.alphaComponent ?? 0 }
            #expect(alpha(50, 97) > 0.5, "at the bottom")
            #expect(alpha(50, 85) < 0.05, "not above the edge")
            #expect(alpha(50, 53) < 0.05, "not mirrored")
        }
    }
#endif
