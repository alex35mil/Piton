import CoreGraphics
import Testing

@testable import PitonKit
@testable import PitonUI

#if os(macOS)
    import AppKit
    import SwiftUI
#endif

/// A tooltip sits beside its view with its pointer at it: below, above when there's no room below, never over the
/// view, inside the window; clamped sideways, the pointer still points at the view.
@MainActor
struct TooltipPlacementTests {
    let window = CGRect(x: 0, y: 0, width: 800, height: 600)
    let size = CGSize(width: 200, height: 50)
    let corner: CGFloat = 5

    private func place(_ anchor: CGRect) -> TooltipPlacement {
        TooltipPlacement(size: size, anchor: anchor, window: window, corner: corner)
    }

    /// The bubble's frame, and the pointer's tip in the window.
    private func frame(_ placement: TooltipPlacement) -> CGRect {
        CGRect(origin: placement.origin, size: size)
    }

    @Test func belowItsViewCenteredWithThePointerAtIt() {
        let anchor = CGRect(x: 300, y: 100, width: 100, height: 20)
        let placement = place(anchor)
        #expect(placement.side == .below)
        #expect(placement.origin.y == anchor.maxY + TooltipPlacement.gap)
        #expect(placement.origin.x + placement.arrowX == anchor.midX)
        #expect(frame(placement).midX == anchor.midX)
    }

    @Test func aboveWhenThereIsNoRoomBelow() {
        let anchor = CGRect(x: 300, y: 560, width: 100, height: 20)
        let placement = place(anchor)
        #expect(placement.side == .above)
        #expect(frame(placement).maxY == anchor.minY - TooltipPlacement.gap)
        #expect(!frame(placement).intersects(anchor))
    }

    @Test(arguments: [
        CGRect(x: 0, y: 200, width: 40, height: 20), CGRect(x: 770, y: 200, width: 30, height: 20),
        CGRect(x: 0, y: 580, width: 20, height: 20), CGRect(x: 780, y: 0, width: 20, height: 20),
    ])
    func nearTheEdgesItStaysInsideAndPointsAtTheView(_ anchor: CGRect) {
        let placement = place(anchor)
        let bubble = frame(placement)
        let inset = window.insetBy(dx: TooltipPlacement.margin, dy: TooltipPlacement.margin)
        #expect(bubble.minX >= inset.minX && bubble.maxX <= inset.maxX, "\(bubble)")
        #expect(!bubble.intersects(anchor), "never over its view: \(bubble)")
        let tip = placement.origin.x + placement.arrowX
        // At the view's middle, or as near as the bubble's corner allows: always over the view.
        #expect(tip >= anchor.minX && tip <= anchor.maxX, "the pointer over its view: \(tip)")
        #expect(placement.arrowX >= corner + TooltipPlacement.arrow.width / 2)
        #expect(placement.arrowX <= size.width - corner - TooltipPlacement.arrow.width / 2)
    }

    /// Room on neither side: the roomier, still not over the view.
    @Test func theRoomierSideWhenNeitherFits() {
        let short = CGRect(x: 0, y: 0, width: 800, height: 100)
        let anchor = CGRect(x: 300, y: 30, width: 100, height: 20)
        let placement = TooltipPlacement(size: size, anchor: anchor, window: short, corner: corner)
        #expect(placement.side == .below)
    }
}

/// On the Mac a tooltip is the pointer's: it ends once the pointer is off its view, a scroll moves what's under it, or
/// the window loses key.
@MainActor
@Test func aTooltipEndsOnceThePointerIsOffItsView() {
    let tooltip = WindowTooltip(text: "Details", anchor: CGRect(x: 100, y: 100, width: 50, height: 20))
    #expect(!tooltip.ends(on: .pointer(CGPoint(x: 120, y: 110))), "on its view")
    #expect(tooltip.ends(on: .pointer(CGPoint(x: 120, y: 140))), "off its view")
    #expect(tooltip.ends(on: .scrolled(visible: CGRect(x: 0, y: 0, width: 400, height: 400))), "its view scrolled")
    #expect(!tooltip.ends(on: .scrolled(visible: CGRect(x: 300, y: 0, width: 100, height: 400))), "another scrolled")
    #expect(tooltip.ends(on: .windowResigned))
}

#if os(macOS)
    /// The bubble holds all its text with its padding around it: a short tooltip, a long one that wraps at the maximum
    /// width (the agent-started-fresh divider's), and a cut title's.
    @MainActor
    @Test(arguments: [
        "Scroll to the bottom",
        "After a pause, the agent started fresh at Mon, 21 Dec · 14:16, with the last exchanges carried over.",
        "#679 Hide the inspector's header while scrolling down and show it again on the first scroll up in the inspector",
    ])
    func theBubbleHoldsItsText(_ text: String) async {
        let theme = Theme(Theme.builtIn, appearance: .dark)
        var bubble = CGSize.zero
        var textSize = CGSize.zero
        var oneLine = CGSize.zero
        let font = theme.typography.data(.caption)
        let root = ZStack(alignment: .topLeading) {
            TooltipBubble(text: text, side: .below, arrowX: 20)
                .fixedSize()
                .onGeometryChange(for: CGSize.self) {
                    $0.size
                } action: {
                    bubble = $0
                }
            // The same text at the width the bubble wraps it at: what it needs.
            Text(text).font(font)
                .frame(width: TooltipBubble.maxWidth, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
                .hidden()
                .onGeometryChange(for: CGSize.self) {
                    $0.size
                } action: {
                    textSize = $0
                }
            Text(text).font(font)
                .fixedSize()
                .hidden()
                .onGeometryChange(for: CGSize.self) {
                    $0.size
                } action: {
                    oneLine = $0
                }
        }
        .environment(\.theme, theme)
        .frame(width: 800, height: 600, alignment: .topLeading)
        let host = NSHostingView(rootView: root)
        host.frame = CGRect(x: 0, y: 0, width: 800, height: 600)
        for _ in 0..<5 {
            host.layoutSubtreeIfNeeded()
            await Task.yield()
            try? await Task.sleep(for: .milliseconds(20))
        }
        let horizontal = (theme.space.s + 2) * 2
        let vertical = theme.space.s * 2 + TooltipPlacement.arrow.height
        // As wide as its text on one line; a longer one wraps, as wide as its widest line, never past the maximum.
        if oneLine.width <= TooltipBubble.maxWidth {
            #expect(abs(bubble.width - oneLine.width - horizontal) <= 1, "its text's width: \(bubble) for \(oneLine)")
        } else {
            #expect(bubble.width <= TooltipBubble.maxWidth + horizontal, "wraps at the maximum: \(bubble)")
            #expect(bubble.width >= TooltipBubble.maxWidth * 0.75 + horizontal, "fills its lines: \(bubble)")
        }
        #expect(bubble.height >= textSize.height + vertical - 0.5, "every line inside: \(bubble) for \(textSize)")
        #expect(bubble.height <= textSize.height + vertical + 0.5, "no room to spare: \(bubble) for \(textSize)")
    }
#endif
