import PitonKit
import SwiftUI
import WebKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A preview's page in a web view that gives it nothing (`PageIsolation`), laid out at `fit`'s size and scaled to be
/// drawn. Each page gets a web view of its own; another size keeps it, with what was done in it.
struct PageView {
    /// How a page comes on screen, once it's painted.
    enum Entrance {
        /// It fades in where nothing was.
        case fading
        /// At once, where the last page was until it went.
        case atOnce
        /// At once, over the last page, which stays until then.
        case overLast
    }

    let page: PreviewPageRef
    let html: Data
    let fit: PreviewFit
    var entrance = Entrance.atOnce
    /// Whether the page has the keyboard focus: set when it takes or loses it, and to give it or take it back.
    @Binding var focused: Bool
    let failed: @MainActor (String) -> Void
    /// Reads the page once it's loaded and on screen; nil as it goes.
    var loaded: @MainActor (PageReader?) -> Void = { _ in }
    /// Takes the pointer from the page, while the user chooses a part of it.
    var pointing: (@MainActor (PagePointing) -> Void)?

    @MainActor fileprivate func update(_ host: PageHost) {
        host.focusChanged = { [$focused] now in
            // Off the responder change that says so: the prompt box follows it by giving up the focus.
            Task { @MainActor in if $focused.wrappedValue != now { $focused.wrappedValue = now } }
        }
        host.failed = failed
        host.loaded = loaded
        host.entrance = entrance
        host.show(page, html: html)
        host.fit = fit
        host.point(pointing)
        host.focus(focused)
    }
}

#if os(macOS)
    extension PageView: NSViewRepresentable {
        func makeNSView(context: Context) -> PageHost { PageHost() }
        func updateNSView(_ host: PageHost, context: Context) { update(host) }
        static func dismantleNSView(_ host: PageHost, coordinator: ()) { host.close() }
    }

    /// The view a page's web view is in.
    final class PageHost: NSView {
        fileprivate let shown = ShownPage()
        /// Whether the page is to have the focus: it took it, or was given it.
        private var wantsFocus = false
        /// What the panel last said: a redraw before it heard of a click still says the old, which isn't taking it back.
        private var asked = false

        var fit = PreviewFit(layout: .zero, scale: 1) {
            didSet { if fit != oldValue { needsLayout = true } }
        }

        override var isFlipped: Bool { true }

        override func layout() {
            super.layout()
            guard let web = shown.web else { return }
            Self.place(web, fit)
        }

        /// Zoomed, the page still lays out at its whole size: its width is its frame's over the zoom, cut to whole points. A
        /// hair less zoom keeps rounding from taking one off, which would put the page under a breakpoint at that width.
        static func place(_ web: WKWebView, _ fit: PreviewFit) {
            let zoom = fit.scale == 1 ? 1 : fit.scale * 0.9999
            if web.pageZoom != zoom, zoom > 0 { web.pageZoom = zoom }
            web.frame = CGRect(origin: .zero, size: fit.drawn)
        }

        fileprivate func added(_ web: PageWebView) {
            web.focusChanged = { [weak self] now in self?.responderChanged(now) }
            web.keepFromTakingFocus()
            addSubview(web)
            needsLayout = true
            // In place of a page that had it, or asked for while this one was being made.
            if wantsFocus { window?.makeFirstResponder(web) }
        }

        private func responderChanged(_ has: Bool) {
            if has {
                wantsFocus = true
                shown.focusChanged(true)
                return
            }
            // Once the window has settled on who's next.
            Task { @MainActor [weak self] in
                guard let self, wantsFocus, let window, let web = shown.web, !Self.has(web, in: window) else { return }
                switch window.firstResponder {
                // Nobody took it: SwiftUI clears the window's focus as the prompt box gives up its own.
                case let next? where next === window || next === window.contentView: window.makeFirstResponder(web)
                default:
                    wantsFocus = false
                    shown.focusChanged(false)
                }
            }
        }

        private static func has(_ web: WKWebView, in window: NSWindow) -> Bool {
            (window.firstResponder as? NSView)?.isDescendant(of: web) == true
        }

        func focus(_ wanted: Bool) {
            guard wanted != asked else { return }
            asked = wanted
            wantsFocus = wanted
            guard let web = shown.web, let window else { return }
            let has = Self.has(web, in: window)
            if wanted, !has { window.makeFirstResponder(web) }
            // Given back: the prompt box takes it from here.
            if !wanted, has { window.makeFirstResponder(nil) }
            if !wanted { shown.focusChanged(false) }
        }
    }
#else
    extension PageView: UIViewRepresentable {
        func makeUIView(context: Context) -> PageHost { PageHost() }
        func updateUIView(_ host: PageHost, context: Context) { update(host) }
        static func dismantleUIView(_ host: PageHost, coordinator: ()) { host.close() }
    }

    /// The view a page's web view is in.
    final class PageHost: UIView {
        fileprivate let shown = ShownPage()
        private var wantsFocus = false

        var fit = PreviewFit(layout: .zero, scale: 1) {
            didSet { if fit != oldValue { setNeedsLayout() } }
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            guard let web = shown.web else { return }
            web.transform = .identity
            web.bounds = CGRect(origin: .zero, size: fit.layout)
            web.center = CGPoint(x: fit.drawn.width / 2, y: fit.drawn.height / 2)
            web.transform = CGAffineTransform(scaleX: fit.scale, y: fit.scale)
        }

        fileprivate func added(_ web: PageWebView) {
            web.focusChanged = { [weak self] now in self?.shown.focusChanged(now) }
            web.allowsLinkPreview = false
            web.scrollView.contentInsetAdjustmentBehavior = .never
            addSubview(web)
            setNeedsLayout()
            if wantsFocus { web.becomeFirstResponder() }
        }

        func focus(_ wanted: Bool) {
            guard wanted != wantsFocus else { return }
            wantsFocus = wanted
            if wanted { shown.web?.becomeFirstResponder() } else { shown.web?.endEditing(true) }
        }
    }
#endif

extension PageHost {
    fileprivate var focusChanged: @MainActor (Bool) -> Void {
        get { shown.focusChanged }
        set { shown.focusChanged = newValue }
    }

    fileprivate var failed: @MainActor (String) -> Void {
        get { shown.failed }
        set { shown.failed = newValue }
    }

    fileprivate var entrance: PageView.Entrance {
        get { shown.entrance }
        set { shown.entrance = newValue }
    }

    /// Shows `page`, unless it's the one shown.
    fileprivate func show(_ page: PreviewPageRef, html: Data) {
        shown.show(page, html: html) { [weak self] web in self?.added(web) }
    }

    fileprivate var loaded: @MainActor (PageReader?) -> Void {
        get { shown.loaded }
        set { shown.loaded = newValue }
    }

    /// Lays the pointer's view over the page, or takes it off.
    fileprivate func point(_ pointing: (@MainActor (PagePointing) -> Void)?) { shown.point(pointing, in: self) }

    fileprivate func close() { shown.close() }
}

/// The page a host shows, and its web view once it's made.
@MainActor
private final class ShownPage {
    private(set) var web: PageWebView?
    var focusChanged: @MainActor (Bool) -> Void = { _ in }
    var failed: @MainActor (String) -> Void = { _ in }
    var loaded: @MainActor (PageReader?) -> Void = { _ in }
    var entrance = PageView.Entrance.atOnce
    private var pointing: (@MainActor (PagePointing) -> Void)?
    private var pointer: PagePointerView?
    private var page: PreviewPageRef?
    /// The web view holds it weakly.
    private var guardian: PageGuardian?
    private var making: Task<Void, Never>?
    /// Waits for the loaded page's first frame.
    private var painting: Task<Void, Never>?
    /// Whether the page is on screen.
    private var isPainted = false
    /// The page before, while it's still on screen in place of this one; its guardian keeps it contained until it goes.
    private var last: (web: PageWebView, guardian: PageGuardian)?

    func show(_ page: PreviewPageRef, html: Data, added: @escaping @MainActor (PageWebView) -> Void) {
        guard page != self.page else { return }
        switch entrance {
        case .fading, .atOnce: close()
        case .overLast: leave()
        }
        self.page = page
        let guardian = PageGuardian(html: html)
        self.guardian = guardian
        guardian.failed = { [weak self] why in self?.failed(why) }
        guardian.finished = { [weak self] in
            guard let self, let web = self.web else { return }
            let reader = PageReader(web, scale: { [weak web] in web.map(Self.scale) ?? 1 })
            self.painting = Task { [weak self, weak web] in
                await reader.painted()
                guard !Task.isCancelled, let self, let web else { return }
                switch self.entrance {
                case .fading: Self.show(web, over: 0.15)
                case .atOnce, .overLast: Self.show(web, over: 0)
                }
                self.isPainted = true
                self.dropLast()
                self.loaded(reader)
            }
        }
        making = Task { [weak self] in
            do {
                let configuration = try await PageIsolation.configuration(serving: guardian)
                guard !Task.isCancelled, let self else { return }
                let web = PageWebView(frame: .zero, configuration: configuration)
                web.navigationDelegate = guardian
                web.uiDelegate = guardian
                self.web = web
                Self.clear(web)
                added(web)
                self.placePointer()
                web.load(URLRequest(url: PageIsolation.address))
            } catch {
                guard !Task.isCancelled else { return }
                self?.failed(String(describing: error))
            }
        }
    }

    /// It's white until its page is painted. Clear rather than hidden: it can have the focus meanwhile.
    private static func clear(_ web: WKWebView) {
        #if os(macOS)
            web.alphaValue = 0
        #else
            web.alpha = 0
        #endif
    }

    private static func show(_ web: WKWebView, over duration: TimeInterval) {
        #if os(macOS)
            NSAnimationContext.runAnimationGroup { context in
                context.duration = duration
                context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                web.animator().alphaValue = 1
            }
        #else
            // The page takes touches meanwhile.
            UIView.animate(withDuration: duration, delay: 0, options: [.curveEaseOut, .allowUserInteraction]) {
                web.alpha = 1
            }
        #endif
    }

    /// What a CSS pixel of the page is on screen.
    private static func scale(_ web: WKWebView) -> Double {
        #if os(macOS)
            Double(web.pageZoom)
        #else
            Double(web.transform.a)
        #endif
    }

    func point(_ pointing: (@MainActor (PagePointing) -> Void)?, in host: PageHost) {
        self.pointing = pointing
        placePointer()
    }

    private func placePointer() {
        switch (pointing != nil, pointer) {
        case (true, nil):
            guard let web, let host = web.superview else { return }
            let view = PagePointerView(over: web) { [weak self] in self?.pointing?($0) }
            view.frame = host.bounds
            host.addSubview(view)
            pointer = view
        case (false, let view?):
            view.removeFromSuperview()
            pointer = nil
        case (true, .some), (false, nil): break
        }
    }

    func close() {
        leave()
        dropLast()
    }

    /// Ends the page. While it's the one on screen it stays there as the last one, only to be seen.
    private func leave() {
        if web != nil { loaded(nil) }
        pointer?.removeFromSuperview()
        pointer = nil
        making?.cancel()
        making = nil
        painting?.cancel()
        painting = nil
        page = nil
        if let web, let guardian {
            web.focusChanged = { _ in }
            guardian.failed = { _ in }
            guardian.finished = {}
            if isPainted {
                dropLast()
                last = (web, guardian)
                #if os(iOS)
                    web.isUserInteractionEnabled = false
                #endif
            } else {
                Self.remove(web)
            }
        }
        web = nil
        guardian = nil
        isPainted = false
    }

    private func dropLast() {
        if let last { Self.remove(last.web) }
        last = nil
    }

    private static func remove(_ web: PageWebView) {
        web.stopLoading()
        web.removeFromSuperview()
    }
}

/// A web view that says when it takes or loses the keyboard focus.
final class PageWebView: WKWebView {
    var focusChanged: @MainActor (Bool) -> Void = { _ in }
    #if os(macOS)
        /// A page's `autofocus` or script takes the window's focus from what the user types in, unless WebKit is told to leave it
        /// alone. A click in the page, and the panel, still give it. WebKit has no public way: without this one the page
        /// takes it as before, and `PageFocus` fails.
        func keepFromTakingFocus() {
            let set = Selector(("_setShouldSuppressFirstResponderChanges:"))
            guard responds(to: set) else { return }
            typealias Setter = @convention(c) (AnyObject, Selector, Bool) -> Void
            unsafeBitCast(method(for: set), to: Setter.self)(self, set, true)
        }
    #endif

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        if took { focusChanged(true) }
        return took
    }

    override func resignFirstResponder() -> Bool {
        let gave = super.resignFirstResponder()
        if gave { focusChanged(false) }
        return gave
    }
}
