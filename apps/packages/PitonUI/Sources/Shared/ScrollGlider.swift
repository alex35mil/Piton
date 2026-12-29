import PitonKit
import QuartzCore
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A request to scroll a SwiftUI scroll view, a key's mostly. `count` tells a repeat from the last one.
struct KeyScroll: Equatable {
    enum Move: Equatable {
        /// Down (1) or up (-1).
        case by(Int)
        /// At once: it shows something else.
        case top
    }

    private(set) var move = Move.top
    private(set) var count = 0

    mutating func scroll(_ direction: Int) {
        move = .by(direction)
        count += 1
    }

    mutating func toTop() {
        move = .top
        count += 1
    }
}

extension View {
    /// This scroll view moves by most of what it shows each time a key asks. `overflows` hears whether there's more than
    /// it shows.
    func scrolls(by request: KeyScroll, overflows: @escaping (Bool) -> Void = { _ in }) -> some View {
        modifier(ScrolledByKeys(request: request, overflows: overflows))
    }
}

extension EnvironmentValues {
    /// Whether a view that SwiftUI scrolls (by the keys, or to what's selected) glides there. A test turns it off: nothing
    /// animates while the display sleeps.
    @Entry var scrollAnimates = true
}

/// Scrolls a SwiftUI view in `scroll`: a short glide, or a jump. A nil animation isn't enough for the jump: a
/// `ScrollViewReader`'s `scrollTo` glides all the same unless the transaction disables animations.
@MainActor
func withScrollAnimation(_ animates: Bool, _ scroll: () -> Void) {
    var transaction = Transaction(animation: animates ? .easeOut(duration: 0.15) : nil)
    transaction.disablesAnimations = !animates
    withTransaction(transaction, scroll)
}

private struct ScrolledByKeys: ViewModifier {
    let request: KeyScroll
    let overflows: (Bool) -> Void
    @Environment(\.scrollAnimates) private var animates
    @State private var position = ScrollPosition(edge: .top)
    @State private var shown = Shown()

    private struct Shown: Equatable {
        var offset: CGFloat = 0
        var height: CGFloat = 0
        var content: CGFloat = 0
    }

    func body(content: Content) -> some View {
        content
            .scrollPosition($position)
            .onScrollGeometryChange(for: Shown.self) { geometry in
                Shown(
                    offset: geometry.contentOffset.y, height: geometry.containerSize.height,
                    content: geometry.contentSize.height)
            } action: { _, now in
                shown = now
                overflows(now.content > now.height + 1)
            }
            .onChange(of: request) { _, request in
                switch request.move {
                case .top: position.scrollTo(edge: .top)
                case .by(let direction):
                    let furthest = max(shown.content - shown.height, 0)
                    let step = max(shown.height * 0.7, 40) * CGFloat(direction)
                    withScrollAnimation(animates && !ScrollGlider.systemReducesMotion()) {
                        position.scrollTo(y: min(max(shown.offset + step, 0), furthest))
                    }
                }
            }
    }
}

/// What `ScrollGlider` scrolls.
@MainActor
protocol GlidingScroll: AnyObject {
    /// How far it's scrolled now.
    var glideOffset: CGFloat { get }
    /// How far it can scroll now.
    var glideRange: ClosedRange<CGFloat> { get }
    /// The view whose display paces the frames; nil without one (a test drives `frame(elapsed:)` itself).
    var glideView: PlatformView? { get }
    /// Scrolls to `offset` at once.
    func glide(to offset: CGFloat)
    /// The glide came to rest by itself: not one `stop` ended.
    func glideRested()
}

/// Scrolls by keyboard steps smoothly, a frame at a time (`ScrollGlide`). With Reduce Motion on, a step is a jump.
@MainActor
final class ScrollGlider {
    private weak var scroll: (any GlidingScroll)?
    private let reducesMotion: @MainActor () -> Bool
    private var state = State.idle

    private enum State {
        case idle
        case gliding(Run)
    }

    private struct Run {
        var glide: ScrollGlide
        /// It goes to the end of what scrolls, wherever that is by then.
        var toEnd: Bool
        /// What the view's rounding of its offset left out so far.
        var owed: CGFloat = 0
        let link: FrameLink?
        /// The view whose display paces it.
        weak var view: PlatformView?
    }

    /// What a step did.
    enum Step: Equatable {
        /// It's where it will be: a jump, or nowhere to go.
        case landed
        case gliding(toEnd: Bool)
    }

    init(_ scroll: any GlidingScroll, reducesMotion: @escaping @MainActor () -> Bool = ScrollGlider.systemReducesMotion)
    {
        self.scroll = scroll
        self.reducesMotion = reducesMotion
    }

    static func systemReducesMotion() -> Bool {
        #if os(macOS)
            NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        #else
            UIAccessibility.isReduceMotionEnabled
        #endif
    }

    /// A line, as every keyboard step counts them: a body line of the conversation's text and the theme's spacing after it.
    static func line(theme: Theme, typography: Typography) -> CGFloat {
        RowStyle.lineHeight(typography.platformContent()) + theme.lineSpacing
    }

    /// The view that paces the glide under way.
    var pacedBy: PlatformView? {
        switch state {
        case .idle: nil
        case .gliding(let run): run.view
        }
    }

    /// How far the glide under way still has to go.
    var distanceLeft: CGFloat {
        switch state {
        case .idle: 0
        case .gliding(let run): run.glide.distance
        }
    }

    /// Moves `points` further, up when negative, as far as it scrolls: on top of what's left of a glide under way.
    func move(by points: CGFloat) -> Step {
        guard let scroll else { return .landed }
        stopIfReplaced(scroll)
        let offset = scroll.glideOffset
        let range = scroll.glideRange
        let target = Self.clamp(offset + distanceLeft + points, to: range)
        if reducesMotion() {
            stop()
            scroll.glide(to: target)
            return .landed
        }
        let toEnd = target >= range.upperBound
        switch state {
        case .idle:
            guard abs(target - offset) >= 0.5 else { return .landed }
            let view = scroll.glideView
            let link = view.map { FrameLink(for: self, on: $0) }
            state = .gliding(Run(glide: ScrollGlide(distance: target - offset), toEnd: toEnd, link: link, view: view))
        case .gliding(var run):
            run.glide.distance = target - offset
            run.toEnd = toEnd
            state = .gliding(run)
        }
        return .gliding(toEnd: toEnd)
    }

    /// Ends a glide of a view that `scroll` no longer scrolls: its display may never give another frame, and what's left
    /// of it isn't the new view's.
    private func stopIfReplaced(_ scroll: any GlidingScroll) {
        guard case .gliding(let run) = state, run.view !== scroll.glideView else { return }
        stop()
    }

    /// Ends the glide where it is.
    func stop() {
        switch state {
        case .idle: break
        case .gliding(let run):
            run.link?.stop()
            state = .idle
        }
    }

    /// One frame of the glide, `elapsed` seconds after the last.
    func frame(elapsed: TimeInterval) {
        guard let scroll else { return stop() }
        stopIfReplaced(scroll)
        guard case .gliding(var run) = state else { return }
        let range = scroll.glideRange
        let offset = scroll.glideOffset + run.owed
        if run.toEnd { run.glide.distance = range.upperBound - offset }
        let whole = run.glide.distance
        let wanted = offset + run.glide.advance(by: elapsed)
        var target = Self.clamp(wanted, to: range)
        if target != wanted {
            // At an end of what scrolls: whatever is left goes on from a standstill, back from it or nowhere.
            run.glide.speed = 0
            run.glide.distance = Self.clamp(offset + whole, to: range) - target
        }
        let settled = run.glide.isSettled
        if settled { target = Self.clamp(target + run.glide.distance, to: range) }
        // Kept before the scroll, which can end the glide (what it reports may move the list elsewhere).
        state = .gliding(run)
        scroll.glide(to: target)
        guard case .gliding(var moved) = state else { return }
        if settled {
            stop()
            scroll.glideRested()
        } else {
            moved.owed = target - scroll.glideOffset
            state = .gliding(moved)
        }
    }

    private static func clamp(_ offset: CGFloat, to range: ClosedRange<CGFloat>) -> CGFloat {
        min(max(offset, range.lowerBound), range.upperBound)
    }
}

/// A display link that gives a glider its frames. The link keeps its target alive, so the glider is held weakly: the
/// link ends with it.
@MainActor
private final class FrameLink: NSObject {
    private weak var glider: ScrollGlider?
    private var link: CADisplayLink?
    /// When the last frame showed.
    private var last: CFTimeInterval?

    init(for glider: ScrollGlider, on view: PlatformView) {
        self.glider = glider
        super.init()
        #if os(macOS)
            let link = view.displayLink(target: self, selector: #selector(tick))
        #else
            let link = CADisplayLink(target: self, selector: #selector(tick))
            // As fast as the display goes: iOS holds a link at 60 Hz otherwise.
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
        #endif
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func stop() {
        link?.invalidate()
        link = nil
    }

    @objc private func tick(_ link: CADisplayLink) {
        guard let glider else { return stop() }
        let elapsed = last.map { link.targetTimestamp - $0 } ?? link.duration
        last = link.targetTimestamp
        glider.frame(elapsed: elapsed)
    }
}
