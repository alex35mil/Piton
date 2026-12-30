import SwiftUI

/// A funnel, for filtering: SF Symbols has none, and its three shorter and shorter lines read as sorting. An outline, on a
/// 16-unit square.
struct FunnelMark: View {
    let size: CGFloat

    var body: some View {
        Outline()
            .stroke(.foreground, style: StrokeStyle(lineWidth: size / 11, lineCap: .round, lineJoin: .round))
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }

    private struct Outline: Shape {
        func path(in rect: CGRect) -> Path {
            let at = { (x: CGFloat, y: CGFloat) in
                CGPoint(x: rect.minX + rect.width * x / 16, y: rect.minY + rect.height * y / 16)
            }
            var path = Path()
            path.addLines([
                at(1.5, 2.5), at(14.5, 2.5), at(9.8, 8.3), at(9.8, 12.6), at(6.2, 14.4), at(6.2, 8.3),
            ])
            path.closeSubpath()
            return path
        }
    }
}
