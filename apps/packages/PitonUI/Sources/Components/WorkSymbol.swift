import SwiftUI

/// The Work widget's marks share a 20-unit grid and round, 1.5-unit strokes. Scale the ink with the
/// grid so the stroke weight stays proportional to the row's type size.
enum WorkSymbol: Shape {
    case current, blocked, blocks, plan, pullRequest, branch, tasks, history

    func path(in rect: CGRect) -> Path {
        let scale = min(rect.width, rect.height) / 20
        return ink.applying(
            CGAffineTransform(translationX: rect.midX - 10 * scale, y: rect.midY - 10 * scale).scaledBy(
                x: scale, y: scale))
    }

    private var ink: Path {
        var lines = Path()
        var fill = Path()

        func circle(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) -> CGRect {
            CGRect(x: x - r, y: y - r, width: 2 * r, height: 2 * r)
        }

        func list(from x: CGFloat) {
            for y: CGFloat in [5, 10, 15] {
                lines.move(to: CGPoint(x: x, y: y))
                lines.addLine(to: CGPoint(x: 18, y: y))
            }
        }

        func stem() {
            lines.addEllipse(in: circle(5, 4, 2))
            lines.addEllipse(in: circle(5, 16, 2))
            lines.move(to: CGPoint(x: 5, y: 6))
            lines.addLine(to: CGPoint(x: 5, y: 14))
        }

        switch self {
        case .current:
            lines.addEllipse(in: circle(10, 10, 8))
            fill.addEllipse(in: circle(10, 10, 3.5))
        case .blocked:
            lines.addEllipse(in: circle(10, 10, 8))
            lines.move(to: CGPoint(x: 4.35, y: 4.35))
            lines.addLine(to: CGPoint(x: 15.65, y: 15.65))
        case .blocks:
            lines.move(to: CGPoint(x: 3, y: 3))
            lines.addLine(to: CGPoint(x: 3, y: 17))
            lines.move(to: CGPoint(x: 7, y: 10))
            lines.addLine(to: CGPoint(x: 17, y: 10))
            lines.move(to: CGPoint(x: 13, y: 6))
            lines.addLine(to: CGPoint(x: 17, y: 10))
            lines.addLine(to: CGPoint(x: 13, y: 14))
        case .plan:
            list(from: 7)
            for y: CGFloat in [5, 10, 15] {
                lines.move(to: CGPoint(x: 2, y: y))
                lines.addLine(to: CGPoint(x: 3, y: y))
            }
        case .pullRequest:
            stem()
            lines.addEllipse(in: circle(15, 16, 2))
            lines.move(to: CGPoint(x: 15, y: 14))
            lines.addLine(to: CGPoint(x: 15, y: 8))
            lines.addQuadCurve(to: CGPoint(x: 11, y: 4), control: CGPoint(x: 15, y: 4))
            lines.addLine(to: CGPoint(x: 9, y: 4))
            lines.move(to: CGPoint(x: 12, y: 1))
            lines.addLine(to: CGPoint(x: 9, y: 4))
            lines.addLine(to: CGPoint(x: 12, y: 7))
        case .branch:
            stem()
            lines.addEllipse(in: circle(15, 4, 2))
            lines.move(to: CGPoint(x: 15, y: 6))
            lines.addQuadCurve(to: CGPoint(x: 10, y: 11), control: CGPoint(x: 15, y: 11))
            lines.addQuadCurve(to: CGPoint(x: 5, y: 14), control: CGPoint(x: 5, y: 11))
        case .tasks:
            list(from: 9)
            lines.move(to: CGPoint(x: 2, y: 5))
            lines.addLine(to: CGPoint(x: 3.5, y: 6.5))
            lines.addLine(to: CGPoint(x: 6.5, y: 2.5))
            lines.addEllipse(in: circle(4, 10, 1.4))
            lines.addEllipse(in: circle(4, 15, 1.4))
        case .history:
            // The long clockwise sweep of M2 8a8 8 0 1 1 .5 5, ending at (2.5, 13).
            lines.addArc(
                center: CGPoint(x: 9.807535, y: 9.744246), radius: 8, startAngle: .degrees(-167.4066),
                endAngle: .degrees(155.9854), clockwise: false)
            lines.move(to: CGPoint(x: 1, y: 4))
            lines.addLine(to: CGPoint(x: 2, y: 8))
            lines.addLine(to: CGPoint(x: 6, y: 7))
            lines.move(to: CGPoint(x: 10, y: 5))
            lines.addLine(to: CGPoint(x: 10, y: 10))
            lines.addLine(to: CGPoint(x: 13, y: 12))
        }

        let stroke = StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round)
        if fill.isEmpty { return lines.strokedPath(stroke) }
        lines.addPath(fill)
        return lines.strokedPath(stroke).union(fill)
    }
}
