#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// A context menu opens on a right-click or a Control-click on its view, only while active and only where nothing is
    /// drawn over the view (the prompt box over a queued message); a plain click, a click outside or on what covers the
    /// view, or another window's click goes on to what's under it.
    @MainActor
    @Test func aContextClickOnTheViewOpensIt() throws {
        // A 300×200 view; its left 100 points covered by another, as the prompt box covers the conversation.
        let root = ZStack(alignment: .topLeading) {
            Color.blue.frame(width: 300, height: 200).overlay(ContextClickMonitor(active: true, open: { _ in }))
            Color.red.frame(width: 100, height: 200)
        }
        .frame(width: 400, height: 300, alignment: .topLeading)
        let hosting = NSHostingView(rootView: root)
        hosting.frame = CGRect(x: 0, y: 0, width: 400, height: 300)
        let window = NSWindow(contentRect: hosting.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        let view = try #require(monitor(in: hosting))
        let other = NSWindow(contentRect: hosting.frame, styleMask: [.borderless], backing: .buffered, defer: false)

        // In the window's coordinates, from the bottom: the view's top is at y 300, so y 270 is 30 below it.
        func event(
            _ type: NSEvent.EventType, x: CGFloat, y: CGFloat = 270, _ modifiers: NSEvent.ModifierFlags = [],
            in target: NSWindow? = nil
        ) throws -> NSEvent {
            try #require(
                NSEvent.mouseEvent(
                    with: type, location: NSPoint(x: x, y: y), modifierFlags: modifiers, timestamp: 0,
                    windowNumber: (target ?? window).windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                    pressure: 1))
        }

        #expect(view.takes(try event(.rightMouseDown, x: 150)) == CGPoint(x: 150, y: 30), "from its top-leading corner")
        #expect(view.takes(try event(.leftMouseDown, x: 150, .control)) != nil, "Control-click")
        #expect(view.takes(try event(.leftMouseDown, x: 150)) == nil, "a plain click goes on")
        #expect(view.takes(try event(.leftMouseDown, x: 150, [.control, .command])) == nil, "another chord goes on")
        #expect(view.takes(try event(.rightMouseDown, x: 50)) == nil, "covered: what's over it takes it")
        #expect(view.takes(try event(.rightMouseDown, x: 350)) == nil, "outside the view")
        #expect(view.takes(try event(.rightMouseDown, x: 150, y: 50)) == nil, "below the view")
        #expect(view.takes(try event(.rightMouseDown, x: 150, in: other)) == nil, "another window's")
        #expect(view.hitTest(NSPoint(x: 150, y: 150)) == nil, "it never takes a click itself")
        view.active = false
        #expect(view.takes(try event(.rightMouseDown, x: 150)) == nil, "inactive")
    }

    @MainActor
    private func monitor(in view: NSView) -> ContextClickMonitor.MonitorView? {
        if let found = view as? ContextClickMonitor.MonitorView { return found }
        return view.subviews.lazy.compactMap { monitor(in: $0) }.first
    }
#endif
