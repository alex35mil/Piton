import QuartzCore
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Work going on along a straight edge: a thin light sweeping across it, in a role's color (the accent by default). Laid
/// over the window's top while the connection is being opened (`LinkNoticeView`), `height` thick (the theme's border
/// width by default). On a surface with corners, the light follows them, along its bottom and back along its top
/// (`EdgeLightView.follow`).
///
/// Core Animation runs the sweep (a gradient layer's position in a small platform view), as `PitonSpinner`'s bars, so
/// no SwiftUI view updates or lays out per frame. With Reduce Motion the light stands still in the middle.
struct PitonEdgeLight: View {
    var role: Role = .accent
    var height: CGFloat?
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Sweep(color: role.colors(theme).fg, animated: !reduceMotion)
            .frame(height: height ?? theme.borderWidth)
            .frame(maxWidth: .infinity)
            .accessibilityHidden(true)
    }
}

/// How the light moves: a band this wide, crossing in one cycle.
private enum Band {
    /// The band's width, as a fraction of the edge.
    static let width: CGFloat = 0.4
    static let cycle: CFTimeInterval = 1.6
}

/// A surface's edges the light takes in turn: along the bottom to the right, then, once it's gone there, along the top
/// back to the left. Each edge has its own light, waiting out of sight during the other's turn; started together, they
/// read as one.
enum LitEdge: CaseIterable {
    case bottom, top
}

@MainActor
private final class SweepLayers {
    /// Holds the band and stays still, so its mask (an edge that isn't straight) does too.
    private let track = CALayer()
    private let band = CAGradientLayer()
    private var animated = true
    private var width: CGFloat = 0
    /// The surface's edge it lights; nil for a straight edge of its own, crossed again and again.
    private var edge: LitEdge?

    func install(in layer: CALayer) {
        layer.masksToBounds = true
        band.startPoint = CGPoint(x: 0, y: 0.5)
        band.endPoint = CGPoint(x: 1, y: 0.5)
        track.addSublayer(band)
        layer.addSublayer(track)
    }

    /// Shows the light only inside `strip`, in the view's space: the surface's `edge`.
    func follow(_ edge: LitEdge, strip: CGPath, inWindow: Bool) {
        if self.edge != edge {
            self.edge = edge
            run(inWindow: inWindow)
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let mask = track.mask as? CAShapeLayer ?? CAShapeLayer()
        mask.path = strip
        track.mask = mask
        CATransaction.commit()
    }

    func update(color: CGColor, animated: Bool, inWindow: Bool) {
        let restart = self.animated != animated
        self.animated = animated
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        band.colors = [color.copy(alpha: 0)!, color, color.copy(alpha: 0)!]
        CATransaction.commit()
        if restart { run(inWindow: inWindow) }
    }

    func layout(in bounds: CGRect, inWindow: Bool) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        track.frame = bounds
        band.bounds = CGRect(x: 0, y: 0, width: bounds.width * Band.width, height: bounds.height)
        band.position = CGPoint(x: bounds.midX, y: bounds.midY)
        CATransaction.commit()
        if bounds.width != width {
            width = bounds.width
            run(inWindow: inWindow)
        }
    }

    /// Sweeps while in a window and animated; otherwise the band rests in the middle, on a surface only the bottom's.
    func run(inWindow: Bool) {
        band.removeAnimation(forKey: "sweep")
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        band.isHidden = !animated && edge == .top
        CATransaction.commit()
        guard animated, inWindow, width > 0 else { return }
        let left = -width * Band.width / 2
        let right = width - left
        let sweep = CAKeyframeAnimation(keyPath: "position.x")
        switch edge {
        case nil:
            sweep.values = [left, right]
            sweep.duration = Band.cycle
        case .bottom:
            sweep.values = [left, right, right]
            sweep.duration = Band.cycle * 2
        case .top:
            sweep.values = [right, right, left]
            sweep.duration = Band.cycle * 2
        }
        sweep.repeatCount = .infinity
        sweep.isRemovedOnCompletion = false
        band.add(sweep, forKey: "sweep")
    }
}

extension CGPath {
    /// The band along this outline's `edge`, `thickness` deep, in a space whose y grows down: what the outline covers
    /// that it wouldn't if it moved away from that edge by `thickness`. It runs into a rounded or cut corner, thinning to
    /// nothing where the side is upright, and never leaves the outline.
    func strip(along edge: LitEdge, thickness: CGFloat) -> CGPath {
        let away =
            switch edge {
            case .bottom: -thickness
            case .top: thickness
            }
        var move = CGAffineTransform(translationX: 0, y: away)
        guard let moved = copy(using: &move) else { return self }
        return subtracting(moved)
    }
}

extension EdgeLightView {
    /// Lays the light along `edge` of the surface drawn with `outline` (in the superview's space), `thickness` deep,
    /// following its corners. No thickness (a theme's borders can be 0 wide) shows no light.
    func follow(_ edge: LitEdge, of outline: CGPath, thickness: CGFloat) {
        let strip = outline.strip(along: edge, thickness: thickness)
        // An empty path's box is null, at infinity: no frame for a view.
        frame = strip.isEmpty ? .zero : strip.boundingBoxOfPath
        var local = CGAffineTransform(translationX: -frame.minX, y: -frame.minY)
        layers.follow(edge, strip: strip.copy(using: &local) ?? strip, inWindow: window != nil)
    }
}

/// The light as a platform view: `PitonEdgeLight` hosts one, and the conversation's native rows lay one along each
/// `LitEdge` of a working block.
#if os(macOS)
    final class EdgeLightView: NSView {
        fileprivate let layers = SweepLayers()

        override var isFlipped: Bool { true }

        override init(frame: NSRect) {
            super.init(frame: frame)
            wantsLayer = true
            layers.install(in: layer!)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        override var intrinsicContentSize: NSSize {
            NSSize(width: NSView.noIntrinsicMetric, height: NSView.noIntrinsicMetric)
        }

        func update(color: CGColor, animated: Bool) {
            layers.update(color: color, animated: animated, inWindow: window != nil)
        }

        override func layout() {
            super.layout()
            layers.layout(in: bounds, inWindow: window != nil)
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            layers.run(inWindow: window != nil)
        }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }

    private struct Sweep: NSViewRepresentable {
        let color: Color
        let animated: Bool

        func makeNSView(context: Context) -> EdgeLightView { EdgeLightView() }

        func updateNSView(_ view: EdgeLightView, context: Context) {
            view.update(color: color.resolve(in: context.environment).cgColor, animated: animated)
        }
    }
#else
    final class EdgeLightView: UIView {
        fileprivate let layers = SweepLayers()

        override init(frame: CGRect) {
            super.init(frame: frame)
            isUserInteractionEnabled = false
            backgroundColor = .clear
            layers.install(in: layer)
            // The system drops layer animations when the app goes to the background; this brings them back.
            NotificationCenter.default.addObserver(
                self, selector: #selector(foreground), name: UIApplication.willEnterForegroundNotification,
                object: nil)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        override var intrinsicContentSize: CGSize {
            CGSize(width: UIView.noIntrinsicMetric, height: UIView.noIntrinsicMetric)
        }

        func update(color: CGColor, animated: Bool) {
            layers.update(color: color, animated: animated, inWindow: window != nil)
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            layers.layout(in: bounds, inWindow: window != nil)
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            layers.run(inWindow: window != nil)
        }

        @objc private func foreground() {
            layers.run(inWindow: window != nil)
        }
    }

    private struct Sweep: UIViewRepresentable {
        let color: Color
        let animated: Bool

        func makeUIView(context: Context) -> EdgeLightView { EdgeLightView() }

        func updateUIView(_ view: EdgeLightView, context: Context) {
            view.update(color: color.resolve(in: context.environment).cgColor, animated: animated)
        }
    }
#endif
