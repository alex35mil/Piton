import PitonKit
import SwiftUI

/// Scrolls the session list for the keys (`app.scroll_sidebar_up`, `app.scroll_sidebar_down`), gliding as the
/// conversation does (`ScrollGlider`). SwiftUI gives no way to move its scroll view a frame at a time, so this finds the
/// AppKit or UIKit one behind the list, from a view the list puts there (`SidebarAnchor`).
@MainActor
final class SidebarScroller: NSObject, GlidingScroll {
    /// The view behind the list on screen.
    fileprivate(set) weak var anchor: PlatformView?
    /// A line's height, the conversation's (`ScrollGlider.line`): the list says it as the theme and fonts change.
    fileprivate(set) var line: CGFloat = 0
    private(set) lazy var glider = ScrollGlider(self, reducesMotion: reducesMotion)
    private let reducesMotion: @MainActor () -> Bool
    #if os(iOS)
        /// The list whose drags end a glide.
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

    /// Whether the list is on screen: not with the sidebar hidden, or another screen in its place.
    var canScroll: Bool { list != nil }

    /// Down by `count` lines, up when negative.
    func scroll(lines count: Int) {
        guard let list else { return }
        #if os(iOS)
            if watched !== list {
                list.panGestureRecognizer.addTarget(self, action: #selector(dragged))
                watched = list
            }
            // A flick still slowing down stops first.
            if list.isDecelerating { list.setContentOffset(list.contentOffset, animated: false) }
        #endif
        _ = glider.move(by: CGFloat(count) * line)
    }

    /// Something else moves the list: the glide ends where it is.
    func stop() { glider.stop() }

    #if os(macOS)
        @objc private func userScrolled(_ note: Notification) {
            if let scrolled = note.object as? NSScrollView, scrolled === list { stop() }
        }
    #else
        @objc private func dragged(_ pan: UIPanGestureRecognizer) {
            if pan.state == .began { stop() }
        }
    #endif

    // MARK: GlidingScroll

    var glideOffset: CGFloat {
        #if os(macOS)
            list?.contentView.bounds.minY ?? 0
        #else
            list?.contentOffset.y ?? 0
        #endif
    }

    var glideRange: ClosedRange<CGFloat> {
        guard let list else { return 0...0 }
        #if os(macOS)
            // As the clip view allows, its insets included.
            let clip = list.contentView
            func reach(_ y: CGFloat) -> CGFloat {
                clip.constrainBoundsRect(NSRect(origin: NSPoint(x: clip.bounds.minX, y: y), size: clip.bounds.size))
                    .minY
            }
            let top = reach(-1_000_000)
            return top...max(reach(1_000_000), top)
        #else
            let insets = list.adjustedContentInset
            return -insets.top...max(list.contentSize.height + insets.bottom - list.bounds.height, -insets.top)
        #endif
    }

    var glideView: PlatformView? { list }

    func glide(to offset: CGFloat) {
        guard let list else { return }
        #if os(macOS)
            list.contentView.scroll(to: NSPoint(x: list.contentView.bounds.minX, y: offset))
            list.reflectScrolledClipView(list.contentView)
        #else
            list.contentOffset.y = offset
        #endif
    }

    func glideRested() {}

    // MARK: The list's scroll view

    /// The scroll view over the anchor, while it shows in the window: the nearest one that covers the anchor's middle.
    private var list: PlatformScrollView? {
        guard let anchor, let window = anchor.window else { return nil }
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
            if let found = Self.scrollView(in: current, over: middle) { return found }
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

/// The view behind the session list that says where it is.
@MainActor
struct SidebarAnchor {
    let scroller: SidebarScroller
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(scroller: SidebarScroller) {
        self.scroller = scroller
    }

    fileprivate func make() -> PlatformView {
        let view = PlatformView()
        #if os(iOS)
            view.isUserInteractionEnabled = false
        #endif
        return view
    }

    fileprivate func update(_ view: PlatformView) {
        scroller.anchor = view
        scroller.line = ScrollGlider.line(theme: theme, typography: typography)
    }
}

#if os(macOS)
    extension SidebarAnchor: NSViewRepresentable {
        func makeNSView(context: Context) -> NSView { make() }
        func updateNSView(_ view: NSView, context: Context) { update(view) }
    }
#else
    extension SidebarAnchor: UIViewRepresentable {
        func makeUIView(context: Context) -> UIView { make() }
        func updateUIView(_ view: UIView, context: Context) { update(view) }
    }
#endif
