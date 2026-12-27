import AppKit

/// The process as AppKit sees it: an app in front with a key window, though nothing it draws is ever shown and the
/// user's own app stays active. SwiftUI and the app's code ask it for the key window (`NSApp.keyWindow`), and it hands
/// them the steps' events, as AppKit hands an active app the user's.
///
/// Nothing in it reaches the user's Mac: see `SwappedAppKit`.
final class RenderApp: NSApplication {
    /// The windows shown as key, last on top: a screen's, then what it opened over itself (the image viewer).
    private var keys: [NSWindow] = []
    /// The window last told it's key.
    private weak var told: NSWindow?
    /// What the screen asked the Mac for that a step can't go on into, to say after the step: a link opened, or a system
    /// menu shown (its entries).
    var asked: [String] = []
    /// The modifiers held during the step running now.
    var held: NSEvent.ModifierFlags = []

    /// A local event monitor of the app's, itself the token that removes it. An object, kept in `monitors`: whoever adds
    /// one needn't retain it (AppKit doesn't).
    final class Monitor: NSObject {
        let mask: NSEvent.EventTypeMask
        let handler: (NSEvent) -> NSEvent?

        init(mask: NSEvent.EventTypeMask, handler: @escaping (NSEvent) -> NSEvent?) {
            self.mask = mask
            self.handler = handler
        }
    }
    /// Kept here, not by AppKit, which runs them in an order that changes from one run to the next.
    private var monitors: [Monitor] = []

    /// Makes this process's app: called before anything else asks for `NSApplication.shared`, which keeps the class it's
    /// first asked of.
    static func start() -> RenderApp {
        guard let app = RenderApp.shared as? RenderApp else {
            preconditionFailure("another NSApplication was made first")
        }
        // No Dock icon, no menu bar, and never the active app.
        app.setActivationPolicy(.prohibited)
        app.mainMenu = editMenu()
        SwappedAppKit.install()
        // Any other system menu closes as it opens.
        NotificationCenter.default.addObserver(
            forName: NSMenu.didBeginTrackingNotification, object: nil, queue: nil
        ) { [weak app] note in
            nonisolated(unsafe) let menu = note.object as? NSMenu
            MainActor.assumeIsolated {
                guard let menu else { return }
                app?.note(menu)
                menu.cancelTrackingWithoutAnimation()
            }
        }
        // macOS's default, whatever this Mac has connected: scroll bars show while scrolling.
        UserDefaults.standard.setVolatileDomain(
            ["AppleShowScrollBars": "WhenScrolling"], forName: UserDefaults.argumentDomain)
        return app
    }

    // MARK: Windows

    override var isActive: Bool { true }
    override var mainWindow: NSWindow? { keyWindow }

    /// The top window, or the sheet over it.
    override var keyWindow: NSWindow? {
        guard var window = keys.last(where: \.isVisible) else { return nil }
        while let sheet = window.attachedSheet { window = sheet }
        return window
    }

    /// `window` was shown as key.
    func took(_ window: NSWindow) {
        keys.removeAll { $0 === window || !$0.isVisible }
        keys.append(window)
        tellKey()
    }

    /// Tells the windows which of them is key now, as AppKit does when it changes: SwiftUI gives a window's views focus
    /// and their active look by it.
    func tellKey() {
        let now = keyWindow
        guard now !== told else { return }
        let center = NotificationCenter.default
        if let told { center.post(name: NSWindow.didResignKeyNotification, object: told) }
        told = now
        guard let now else { return }
        center.post(name: NSWindow.didBecomeKeyNotification, object: now)
        center.post(name: NSWindow.didBecomeMainNotification, object: now)
    }

    // MARK: Events

    func add(_ monitor: Monitor) { monitors.append(monitor) }
    func remove(_ monitor: Monitor) { monitors.removeAll { $0 === monitor } }

    /// The monitors first, newest first, then the window. AppKit drops an inactive app's keys, so they go to the window
    /// from here, a shortcut first.
    override func sendEvent(_ event: NSEvent) {
        var event = event
        for monitor in monitors.reversed() where monitor.mask.contains(.init(type: event.type)) {
            guard let next = monitor.handler(event) else { return }
            event = next
        }
        switch event.type {
        case .keyDown, .keyUp: deliver(event)
        case .rightMouseDown: if !noteMenu(event) { super.sendEvent(event) }
        default: super.sendEvent(event)
        }
    }

    /// Notes the system's context menu that a right-click opens, instead of showing it: a shown one holds the app until
    /// someone picks from it. False when there's none.
    private func noteMenu(_ event: NSEvent) -> Bool {
        guard let content = event.window?.contentView else { return false }
        let point = content.superview?.convert(event.locationInWindow, from: nil) ?? event.locationInWindow
        var view = content.hitTest(point)
        while let asked = view {
            if let menu = asked.menu(for: event) {
                menu.update()
                note(menu)
                return true
            }
            view = asked.superview
        }
        return false
    }

    private func note(_ menu: NSMenu) {
        let entries = menu.items.filter { !$0.isSeparatorItem }.map(\.title).joined(separator: ", ")
        asked.append("a system menu, not shown: \(entries)")
    }

    private func deliver(_ event: NSEvent) {
        guard let window = event.window ?? keyWindow else { return }
        if event.type == .keyDown, !event.modifierFlags.isDisjoint(with: [.command, .control]),
            window.performKeyEquivalent(with: event) || mainMenu?.performKeyEquivalent(with: event) == true
        {
            return
        }
        window.sendEvent(event)
    }

    /// The Edit menu's keys, which SwiftUI gives the app: a text field takes them from the menu.
    private static func editMenu() -> NSMenu {
        let edit = NSMenu(title: "Edit")
        for (title, action, key) in [
            ("Undo", Selector(("undo:")), "z"), ("Redo", Selector(("redo:")), "Z"),
            ("Cut", #selector(NSText.cut(_:)), "x"), ("Copy", #selector(NSText.copy(_:)), "c"),
            ("Paste", #selector(NSText.paste(_:)), "v"), ("Select All", #selector(NSText.selectAll(_:)), "a"),
        ] {
            edit.addItem(withTitle: title, action: action, keyEquivalent: key)
        }
        let item = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
        item.submenu = edit
        let menu = NSMenu()
        menu.addItem(item)
        return menu
    }
}
