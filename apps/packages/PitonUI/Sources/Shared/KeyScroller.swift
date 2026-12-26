import PitonKit
import SwiftUI

/// Scrolls one SwiftUI scroll view for the keys (the session list, the Inspector's file, the explorer's preview), gliding
/// as the conversation does (`ScrollGlider`). SwiftUI gives no way to move its scroll view a frame at a time, so this
/// finds the AppKit or UIKit one, from a view its screen puts behind it (`KeyScrollAnchor`).
@MainActor
final class KeyScroller: NSObject, GlidingScroll {
    /// The views behind what's scrolled, the newest last. More than one while a page replaces another: SwiftUI makes the
    /// new one before the old one goes, and may update either last, so which is on screen is looked up (`target`).
    private var anchors: [Anchor] = []

    private struct Anchor {
        weak var view: PlatformView?
    }

    fileprivate func add(_ view: PlatformView) {
        anchors.removeAll { $0.view == nil }
        anchors.append(Anchor(view: view))
    }

    /// A line's height, the conversation's (`ScrollGlider.line`): the anchor says it as the theme and fonts change.
    fileprivate(set) var line: CGFloat = 0
    private(set) lazy var glider = ScrollGlider(self, reducesMotion: reducesMotion)
    private let reducesMotion: @MainActor () -> Bool
    #if os(iOS)
        /// The scroll view whose drags end a glide.
        private weak var watched: PlatformScrollView?
    #endif

    init(reducesMotion: @escaping @MainActor () -> Bool = ScrollGlider.systemReducesMotion) {
        self.reducesMotion = reducesMotion
        super.init()
        #if os(macOS)
            // Posted only for the user's scrolls; a mouse wheel's clicks post the second alone.
            for name in [NSScrollView.willStartLiveScrollNotification, NSScrollView.didLiveScrollNotification] {
                NotificationCenter.default.addObserver(
                    self, selector: #selector(userScrolled), name: name, object: nil)
            }
        #endif
    }

    /// Whether it's on screen: the session list isn't with the sidebar hidden, or another screen in its place.
    var canScroll: Bool { target != nil }

    /// Down by `count` lines, up when negative.
    func scroll(lines count: Int) {
        guard let target else { return }
        #if os(iOS)
            if watched !== target {
                target.panGestureRecognizer.addTarget(self, action: #selector(dragged))
                watched = target
            }
            // A flick still slowing down stops first.
            if target.isDecelerating { target.setContentOffset(target.contentOffset, animated: false) }
        #endif
        _ = glider.move(by: CGFloat(count) * line)
    }

    /// Something else moves it: the glide ends where it is.
    func stop() { glider.stop() }

    #if os(macOS)
        @objc private func userScrolled(_ note: Notification) {
            if let scrolled = note.object as? NSScrollView, scrolled === target { stop() }
        }
    #else
        @objc private func dragged(_ pan: UIPanGestureRecognizer) {
            if pan.state == .began { stop() }
        }
    #endif

    // MARK: GlidingScroll

    var glideOffset: CGFloat {
        #if os(macOS)
            target?.contentView.bounds.minY ?? 0
        #else
            target?.contentOffset.y ?? 0
        #endif
    }

    var glideRange: ClosedRange<CGFloat> {
        guard let target else { return 0...0 }
        #if os(macOS)
            // As the clip view allows, its insets included.
            let clip = target.contentView
            func reach(_ y: CGFloat) -> CGFloat {
                clip.constrainBoundsRect(NSRect(origin: NSPoint(x: clip.bounds.minX, y: y), size: clip.bounds.size))
                    .minY
            }
            let top = reach(-1_000_000)
            return top...max(reach(1_000_000), top)
        #else
            let insets = target.adjustedContentInset
            return -insets.top...max(target.contentSize.height + insets.bottom - target.bounds.height, -insets.top)
        #endif
    }

    var glideView: PlatformView? { target }

    func glide(to offset: CGFloat) {
        guard let target else { return }
        #if os(macOS)
            target.contentView.scroll(to: NSPoint(x: target.contentView.bounds.minX, y: offset))
            target.reflectScrolledClipView(target.contentView)
        #else
            target.contentOffset.y = offset
        #endif
    }

    func glideRested() {}

    // MARK: The scroll view

    /// The scroll view on screen: over the newest anchor that shows in a window.
    private var target: PlatformScrollView? {
        anchors.reversed().lazy.compactMap { $0.view.flatMap(Self.scrollView(over:)) }.first
    }

    /// The scroll view over `anchor`, while it shows in its window: the nearest one that covers the anchor's middle.
    private static func scrollView(over anchor: PlatformView) -> PlatformScrollView? {
        guard let window = anchor.window else { return nil }
        let middle = anchor.convert(CGPoint(x: anchor.bounds.midX, y: anchor.bounds.midY), to: nil)
        #if os(macOS)
            let shown =
                !anchor.isHiddenOrHasHiddenAncestor && window.contentView?.bounds.contains(middle) == true
        #else
            let shown = window.bounds.contains(middle)
        #endif
        guard shown else { return nil }
        var ancestor = anchor.superview
        while let current = ancestor {
            if let found = scrollView(in: current, over: middle) { return found }
            ancestor = current.superview
        }
        return nil
    }

    /// The outermost scroll view inside `view` that covers `point` (in the window).
    private static func scrollView(in view: PlatformView, over point: CGPoint) -> PlatformScrollView? {
        var level = view.subviews
        while !level.isEmpty {
            for case let scroll as PlatformScrollView in level
            where !scroll.isHidden && scroll.bounds.contains(scroll.convert(point, from: nil)) {
                return scroll
            }
            level = level.flatMap(\.subviews)
        }
        return nil
    }
}

/// The view behind what a `KeyScroller` scrolls that says where it is.
@MainActor
struct KeyScrollAnchor {
    let scroller: KeyScroller
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(scroller: KeyScroller) {
        self.scroller = scroller
    }

    fileprivate func make() -> PlatformView {
        let view = PlatformView()
        #if os(iOS)
            view.isUserInteractionEnabled = false
        #endif
        scroller.add(view)
        return view
    }

    fileprivate func update(_ view: PlatformView) {
        scroller.line = ScrollGlider.line(theme: theme, typography: typography)
    }
}

#if os(macOS)
    extension KeyScrollAnchor: NSViewRepresentable {
        func makeNSView(context: Context) -> NSView { make() }
        func updateNSView(_ view: NSView, context: Context) { update(view) }
    }
#else
    extension KeyScrollAnchor: UIViewRepresentable {
        func makeUIView(context: Context) -> UIView { make() }
        func updateUIView(_ view: UIView, context: Context) { update(view) }
    }
#endif
