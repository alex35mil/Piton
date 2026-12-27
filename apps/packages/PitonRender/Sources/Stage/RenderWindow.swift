import AppKit
import SwiftUI
import WebKit

@testable import PitonUI

/// The window a screen is drawn in: on the window list, so SwiftUI runs it as a shown one (a view made again appears), but
/// clear, off every display, and out of the user's pointer's reach.
final class RenderWindow: NSWindow {
    /// What a screen's window looks like.
    enum Chrome {
        /// The Mac app's: no title bar, the traffic lights over the content.
        case window
        /// Only the content: a phone's screen or a component.
        case none
    }

    /// Where the steps' pointer is, in the window's own space; off it until one moves it there.
    var pointer = NSPoint(x: -1, y: -1)

    init(_ view: some View, size: ScreenSize, chrome: Chrome) {
        let style: NSWindow.StyleMask =
            switch chrome {
            case .window: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]
            case .none: [.borderless]
            }
        let start: CGSize =
            switch size {
            case .fixed(let size): size
            // Until its content is laid out (`Fitted`).
            case .fitting(let width): CGSize(width: width, height: 600)
            }
        super.init(contentRect: CGRect(origin: .zero, size: start), styleMask: style, backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        titlebarAppearsTransparent = true
        titleVisibility = .hidden
        let shown: AnyView =
            switch size {
            case .fixed: AnyView(view)
            case .fitting: AnyView(view.modifier(Fitted { [weak self] in self?.fit(height: $0) }))
            }
        let host = Host(rootView: shown)
        // The window sets its own size.
        host.sizingOptions = []
        contentView = host
        setFrame(CGRect(origin: CGPoint(x: -20_000, y: -20_000), size: start), display: false)
        makeKeyAndOrderFront(nil)
        // With keyboard navigation on in this Mac's System Settings, a new window focuses its first button. That's off
        // by default, so a screen starts with the focus only where it puts it.
        if !(firstResponder is NSTextView) { makeFirstResponder(nil) }
    }

    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { true }
    /// Off every display is where it belongs.
    override func constrainFrameRect(_ frame: NSRect, to screen: NSScreen?) -> NSRect { frame }
    override var mouseLocationOutsideOfEventStream: NSPoint { pointer }

    private func fit(height: CGFloat) {
        setFrame(CGRect(x: frame.minX, y: frame.minY, width: frame.width, height: height), display: false)
    }

    /// Says how tall its content is, the title bar's room included.
    private struct Fitted: ViewModifier {
        let height: (CGFloat) -> Void

        func body(content: Content) -> some View {
            content.fixedSize(horizontal: false, vertical: true)
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height + $0.safeAreaInsets.top
                } action: {
                    height($0)
                }
        }
    }

    /// Takes the first click, as a key window does.
    private final class Host: NSHostingView<AnyView> {
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    }
}

extension NSView {
    /// Every view of `type` in it.
    fileprivate func all<Found: NSView>(_ type: Found.Type) -> [Found] {
        subviews.flatMap { view in ((view as? Found).map { [$0] } ?? []) + view.all(type) }
    }
}

extension NSWindow {
    /// How fine a picture is.
    enum PictureScale: Int {
        /// One pixel a point, to compare two.
        case points = 1
        /// A Retina display's two, whatever this Mac's display has.
        case pixels = 2
    }

    /// The window as drawn, with its sheet and the windows it opened over itself in their places.
    func picture(_ scale: PictureScale) -> NSBitmapImageRep? {
        // The frame view, which draws the traffic lights too.
        guard let view = contentView?.superview ?? contentView,
            let bitmap = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: Int(view.bounds.width) * scale.rawValue,
                pixelsHigh: Int(view.bounds.height) * scale.rawValue, bitsPerSample: 8, samplesPerPixel: 4,
                hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 32)
        else { return nil }
        bitmap.size = view.bounds.size
        view.cacheDisplay(in: view.bounds, to: bitmap)
        let over = ([attachedSheet] + (childWindows ?? [])).compactMap { $0 }.filter(\.isVisible)
        guard !over.isEmpty, let context = NSGraphicsContext(bitmapImageRep: bitmap) else { return bitmap }
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = context
        for window in over {
            guard let picture = window.picture(scale) else { continue }
            picture.draw(
                in: CGRect(
                    x: window.frame.minX - frame.minX, y: window.frame.minY - frame.minY, width: window.frame.width,
                    height: window.frame.height))
        }
        return bitmap
    }

    /// Whether every mockup's page on screen is loaded.
    var pagesLoaded: Bool {
        (contentView?.all(PageHost.self) ?? []).allSatisfy { host in
            host.all(WKWebView.self).first.map { !$0.isLoading } ?? false
        }
    }

    /// Puts a picture of each mockup's page over it: another process draws the page, and the window's own picture leaves it
    /// out. Returns them, to be removed once the window's picture is taken.
    func showPages() async -> [NSView] {
        var shown: [NSView] = []
        for web in contentView?.all(WKWebView.self) ?? [] where web.bounds.width > 0 {
            guard let page = try? await web.takeSnapshot(configuration: nil) else { continue }
            let picture = NSImageView(frame: web.bounds)
            picture.image = page
            picture.imageScaling = .scaleAxesIndependently
            web.addSubview(picture)
            shown.append(picture)
        }
        return shown
    }

    /// Lays out what's changed.
    func layOut() {
        contentView?.layoutSubtreeIfNeeded()
        attachedSheet?.layOut()
    }
}
