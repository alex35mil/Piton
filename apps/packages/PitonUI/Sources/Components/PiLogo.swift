import SwiftUI

/// Pi's logo, from the SVG on its site (a 560-unit square, which its shapes divide into 4 by 4 cells): the P, and the
/// block at its lower right. Centered in `rect` with cells of whole points, so its edges stay sharp at a row's size.
struct PiLogoShape: Shape {
    func path(in rect: CGRect) -> Path {
        let side = min(rect.width, rect.height)
        let cell = side < 4 ? side / 4 : (side / 4).rounded(.down)
        var path = Path()
        // M420 280H280V140H140V280H280V420H140V560H0V0H420V280Z
        path.addLines([
            CGPoint(x: 3, y: 2), CGPoint(x: 2, y: 2), CGPoint(x: 2, y: 1), CGPoint(x: 1, y: 1), CGPoint(x: 1, y: 2),
            CGPoint(x: 2, y: 2), CGPoint(x: 2, y: 3), CGPoint(x: 1, y: 3), CGPoint(x: 1, y: 4), CGPoint(x: 0, y: 4),
            CGPoint(x: 0, y: 0), CGPoint(x: 3, y: 0),
        ])
        path.closeSubpath()
        // M560 560H420V280H560V560Z
        path.addRect(CGRect(x: 3, y: 2, width: 1, height: 2))
        return path.applying(
            CGAffineTransform(translationX: rect.midX - 2 * cell, y: rect.midY - 2 * cell).scaledBy(x: cell, y: cell))
    }
}
