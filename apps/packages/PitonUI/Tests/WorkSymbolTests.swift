import SwiftUI
import Testing

@testable import PitonUI

/// Sample the distinctive parts of each mark on its design grid and in a scaled, off-center row slot.
@Test func workMarksKeepTheirInkAndNegativeSpace() {
    let samples: [(WorkSymbol, CGPoint, CGPoint)] = [
        (.current, CGPoint(x: 10, y: 10), CGPoint(x: 4, y: 10)),
        (.blocked, CGPoint(x: 10, y: 10), CGPoint(x: 13, y: 7)),
        (.blocks, CGPoint(x: 3, y: 10), CGPoint(x: 5, y: 10)),
        (.plan, CGPoint(x: 2, y: 10), CGPoint(x: 5, y: 10)),
        (.tasks, CGPoint(x: 6, y: 3), CGPoint(x: 4, y: 10)),
        (.branch, CGPoint(x: 10, y: 11), CGPoint(x: 15, y: 14)),
        (.pullRequest, CGPoint(x: 9, y: 4), CGPoint(x: 10, y: 11)),
        (.history, CGPoint(x: 10, y: 17.75), CGPoint(x: 2, y: 10)),
    ]
    for (mark, ink, gap) in samples {
        for rect in [CGRect(x: 0, y: 0, width: 20, height: 20), CGRect(x: 3, y: 5, width: 24, height: 16)] {
            let path = mark.path(in: rect)
            func point(_ p: CGPoint) -> CGPoint {
                let scale = rect.height / 20
                return CGPoint(x: rect.midX + scale * (p.x - 10), y: rect.midY + scale * (p.y - 10))
            }
            #expect(rect.contains(path.boundingRect))
            #expect(path.contains(point(ink)), "\(mark) ink")
            #expect(!path.contains(point(gap)), "\(mark) gap")
        }
    }
}
