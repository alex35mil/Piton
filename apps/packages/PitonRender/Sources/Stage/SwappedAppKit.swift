import AppKit
import WebKit

/// AppKit's own methods replaced for this process, so that nothing a screen does (or AppKit for it: a sheet, a menu, the
/// color panel) reaches the user's Mac, and nothing the user does reaches the screen:
///
/// - every window is clear and lets clicks through, whatever shows it or animates it;
/// - Copy and Paste use a pasteboard of their own;
/// - a link or a file opened is only noted (`RenderApp.asked`);
/// - nothing is kept in the preferences, so each screen starts as on a device that kept nothing;
/// - the modifiers held are the step's (`RenderApp.held`), and the key window is the one drawn, whose web pages
///   and texts take a click as a key window's do;
/// - event monitors are `RenderApp`'s, which runs them itself.
@MainActor
enum SwappedAppKit {
    static func install() {
        swap(NSWindow.self, #selector(setter: NSWindow.alphaValue), #selector(NSWindow.renderSetAlpha(_:)))
        swap(NSWindow.self, #selector(NSWindow.makeKeyAndOrderFront(_:)), #selector(NSWindow.renderMakeKey(_:)))
        swap(NSWindow.self, #selector(NSWindow.orderFront(_:)), #selector(NSWindow.renderOrderFront(_:)))
        swap(
            NSWindow.self, #selector(NSWindow.orderFrontRegardless), #selector(NSWindow.renderOrderFrontRegardless))
        swap(
            NSWindow.self, #selector(NSWindow.order(_:relativeTo:)), #selector(NSWindow.renderOrder(_:relativeTo:)))
        swap(NSWindow.self, #selector(getter: NSWindow.isKeyWindow), #selector(NSWindow.renderIsKeyWindow))
        swap(NSWindow.self, #selector(getter: NSWindow.isMainWindow), #selector(NSWindow.renderIsMainWindow))
        swap(
            WKWebView.self, #selector(NSView.acceptsFirstMouse(for:)),
            #selector(WKWebView.renderAcceptsFirstMouse(for:)))
        swap(
            NSTextView.self, #selector(NSView.acceptsFirstMouse(for:)),
            #selector(NSTextView.renderAcceptsFirstMouse(for:)))
        swap(
            NSWorkspace.self, #selector(NSWorkspace.open(_:) as (NSWorkspace) -> (URL) -> Bool),
            #selector(NSWorkspace.renderOpen(_:)))
        swap(
            UserDefaults.self, #selector(UserDefaults.set(_:forKey:) as (UserDefaults) -> (Any?, String) -> Void),
            #selector(UserDefaults.renderSet(_:forKey:)))
        swap(
            UserDefaults.self, #selector(UserDefaults.removeObject(forKey:)),
            #selector(UserDefaults.renderRemoveObject(forKey:)))
        // A class's own methods are its metaclass's.
        let pasteboard: AnyClass? = object_getClass(NSPasteboard.self)
        swap(pasteboard, #selector(getter: NSPasteboard.general), #selector(NSPasteboard.renderGeneral))
        let event: AnyClass? = object_getClass(NSEvent.self)
        swap(event, #selector(getter: NSEvent.modifierFlags), #selector(NSEvent.renderModifierFlags))
        swap(
            event, #selector(NSEvent.addLocalMonitorForEvents(matching:handler:)),
            #selector(NSEvent.renderAddLocalMonitor(matching:handler:)))
        swap(event, #selector(NSEvent.removeMonitor(_:)), #selector(NSEvent.renderRemoveMonitor(_:)))
    }

    private static func swap(_ type: AnyClass?, _ original: Selector, _ own: Selector) {
        guard let a = class_getInstanceMethod(type, original), let b = class_getInstanceMethod(type, own) else {
            preconditionFailure("AppKit has no \(original)")
        }
        method_exchangeImplementations(a, b)
    }

    /// This process's app, for the methods below.
    fileprivate static var app: RenderApp? { NSApp as? RenderApp }
}

// Once swapped, each one's own name is AppKit's implementation: `renderOrderFront` calling itself orders it in front.
extension NSWindow {
    @objc fileprivate func renderSetAlpha(_ alpha: CGFloat) { renderSetAlpha(0) }

    private func hide() {
        alphaValue = 0
        ignoresMouseEvents = true
        animationBehavior = .none
    }

    @objc fileprivate func renderMakeKey(_ sender: Any?) {
        hide()
        renderOrderFrontRegardless()
        SwappedAppKit.app?.took(self)
    }

    @objc fileprivate func renderOrderFront(_ sender: Any?) {
        hide()
        renderOrderFront(sender)
    }

    @objc fileprivate func renderOrderFrontRegardless() {
        hide()
        renderOrderFrontRegardless()
    }

    @objc fileprivate func renderOrder(_ place: NSWindow.OrderingMode, relativeTo other: Int) {
        hide()
        renderOrder(place, relativeTo: other)
    }

    @objc fileprivate func renderIsKeyWindow() -> Bool { NSApp.keyWindow === self }
    @objc fileprivate func renderIsMainWindow() -> Bool { NSApp.keyWindow === self }
}

extension NSTextView {
    @objc fileprivate func renderAcceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

extension WKWebView {
    @objc fileprivate func renderAcceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

extension NSPasteboard {
    // Unsafe: made once, and AppKit guards a pasteboard's own state.
    nonisolated(unsafe) private static let own = NSPasteboard.withUniqueName()

    @objc fileprivate class func renderGeneral() -> NSPasteboard { own }
}

extension NSEvent {
    @objc fileprivate class func renderModifierFlags() -> NSEvent.ModifierFlags {
        MainActor.assumeIsolated { SwappedAppKit.app?.held ?? [] }
    }

    @objc fileprivate class func renderAddLocalMonitor(
        matching mask: NSEvent.EventTypeMask, handler: @escaping (NSEvent) -> NSEvent?
    ) -> Any? {
        nonisolated(unsafe) let monitor = RenderApp.Monitor(mask: mask, handler: handler)
        MainActor.assumeIsolated { SwappedAppKit.app?.add(monitor) }
        return monitor
    }

    /// AppKit passes none, or one of its own that it added before the swap, as the app finishes launching.
    @objc dynamic fileprivate class func renderRemoveMonitor(_ monitor: Any?) {
        guard let monitor else { return }
        guard let found = monitor as? RenderApp.Monitor else { return renderRemoveMonitor(monitor) }
        nonisolated(unsafe) let own = found
        MainActor.assumeIsolated { SwappedAppKit.app?.remove(own) }
    }
}

extension NSWorkspace {
    @objc fileprivate func renderOpen(_ url: URL) -> Bool {
        MainActor.assumeIsolated { SwappedAppKit.app?.asked.append("opened \(url.absoluteString)") }
        return true
    }
}

extension UserDefaults {
    @objc fileprivate func renderSet(_ value: Any?, forKey key: String) {}
    @objc fileprivate func renderRemoveObject(forKey key: String) {}
}
