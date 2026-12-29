import AppKit
import Carbon.HIToolbox

@testable import PitonKit
@testable import PitonScreens
@testable import PitonUI

/// Does steps to the window on top, as the window server would hand it the user's events.
@MainActor
struct Driver {
    let app: RenderApp

    /// Why a step couldn't be done.
    enum Problem: Error, CustomStringConvertible {
        case noWindow
        case noElement(String, near: [String])
        case outside(CGPoint, CGSize)
        case nothingScrolls(CGPoint)
        case noSidebar

        var description: String {
            switch self {
            case .noWindow: "no window is open"
            case .noElement(let label, let near):
                "nothing on screen is labeled \(label.debugDescription)"
                    + (near.isEmpty ? "; `--elements` lists what is" : "; near it: \(near.joined(separator: ", "))")
            case .nothingScrolls(let point): "nothing scrolls at \(Int(point.x)),\(Int(point.y))"
            case .noSidebar: "the window has no sidebar"
            case .outside(let point, let size):
                "\(Int(point.x)),\(Int(point.y)) is outside the \(Int(size.width))x\(Int(size.height)) window"
            }
        }
    }

    func click(_ click: Step.Click, _ target: Step.Target) async throws(Problem) {
        let (window, point) = try await place(target)
        move(to: point, in: window)
        try? await Task.sleep(for: .milliseconds(20))
        let (down, up): (NSEvent.EventType, NSEvent.EventType) =
            switch click {
            case .single, .double: (.leftMouseDown, .leftMouseUp)
            case .right: (.rightMouseDown, .rightMouseUp)
            }
        let times =
            switch click {
            case .single, .right: 1
            case .double: 2
            }
        for count in 1...times {
            // The release waits in the queue: a control that follows the pointer itself takes it from there, and
            // otherwise it comes after the press.
            app.postEvent(mouse(up, at: point, in: window, clicks: count), atStart: false)
            app.sendEvent(mouse(down, at: point, in: window, clicks: count))
            try? await Task.sleep(for: .milliseconds(40))
        }
    }

    func hover(_ target: Step.Target) async throws(Problem) {
        let (window, point) = try await place(target)
        move(to: point, in: window)
    }

    func scroll(_ points: Double, _ target: Step.Target?) async throws(Problem) {
        guard let top = app.keyWindow else { throw .noWindow }
        let (window, point) = try await place(
            target ?? .point(CGPoint(x: top.frame.width / 2, y: top.frame.height / 2)))
        move(to: point, in: window)
        guard let scroller = window.contentView.flatMap({ Self.scroller(at: point, in: $0) }) else {
            throw .nothingScrolls(CGPoint(x: point.x, y: window.frame.height - point.y))
        }
        // A scroll view leaves wheel events alone in a window that isn't shown, so it's moved as they would move it: some
        // points a frame, between the notifications of a user's scroll.
        let center = NotificationCenter.default
        center.post(name: NSScrollView.willStartLiveScrollNotification, object: scroller)
        var left = points
        while left != 0 {
            let part = max(-40, min(40, left))
            left -= part
            let clip = scroller.contentView
            let down = scroller.documentView?.isFlipped ?? true
            let wanted = clip.bounds.offsetBy(dx: 0, dy: down ? part : -part)
            clip.scroll(to: clip.constrainBoundsRect(wanted).origin)
            scroller.reflectScrolledClipView(clip)
            center.post(name: NSScrollView.didLiveScrollNotification, object: scroller)
            try? await Task.sleep(for: .milliseconds(16))
        }
        center.post(name: NSScrollView.didEndLiveScrollNotification, object: scroller)
    }

    func press(_ sequence: KeySequence) async throws(Problem) {
        for chord in sequence.chords {
            let shift = chord.modifiers.contains(.shift)
            let characters = Self.characters(chord.key, shift: shift)
            try await key(
                characters, code: KeyEquivalents.keyCodes[chord.key] ?? Self.noKey, Self.flags(chord))
        }
    }

    func type(_ text: String) async throws(Problem) {
        for character in text {
            // A character no US key types comes as an input method would give it: with no key a shortcut names.
            let key = Key(usCharacter: character)
            let shifted = key.map { $0.usCharacter != character } ?? false
            try await self.key(
                String(character), code: key.flatMap { KeyEquivalents.keyCodes[$0] } ?? Self.noKey,
                shifted ? .shift : [])
        }
    }

    // MARK: The window

    /// Makes the window as large as `size`, a few points at a time, as a drag of its corner does.
    func resize(to size: CGSize) async throws(Problem) {
        guard let window = app.keyWindow else { throw .noWindow }
        let start = window.frame
        let steps = 12
        for step in 1...steps {
            let part = CGFloat(step) / CGFloat(steps)
            let now = CGSize(
                width: (start.width + (size.width - start.width) * part).rounded(),
                height: (start.height + (size.height - start.height) * part).rounded())
            window.setFrame(CGRect(origin: start.origin, size: now), display: false)
            window.layOut()
            try? await Task.sleep(for: .milliseconds(16))
        }
    }

    /// Moves the sidebar's edge to `width`, within the sidebar's limits, as a drag of it does.
    func dragSidebar(to width: Double) async throws(Problem) {
        guard let window = app.keyWindow else { throw .noWindow }
        guard let split = window.contentView.flatMap(Self.split(in:)) else { throw .noSidebar }
        split.setPosition(width, ofDividerAt: 0)
        window.layOut()
        try? await Task.sleep(for: .milliseconds(50))
    }

    private static func split(in view: NSView) -> NSSplitView? {
        if let split = view as? NSSplitView, split.isVertical, split.arrangedSubviews.count > 1 { return split }
        return view.subviews.lazy.compactMap(split(in:)).first
    }

    // MARK: Keys

    /// A code no key of the app's has.
    private static let noKey: UInt16 = 0x7F

    private func key(_ characters: String, code: UInt16, _ flags: NSEvent.ModifierFlags) async throws(Problem) {
        app.held = flags
        defer { app.held = [] }
        for type in [NSEvent.EventType.keyDown, .keyUp] {
            guard let window = app.keyWindow else { throw .noWindow }
            guard
                let event = NSEvent.keyEvent(
                    with: type, location: .zero, modifierFlags: flags,
                    timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                    characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code)
            else { preconditionFailure("NSEvent couldn't make a key event") }
            // Through the app's queue, as the window server's come: a key the app sends again (`PromptBoxLink`) goes in front of
            // the ones waiting there.
            app.postEvent(event, atStart: false)
        }
        // Faster than anyone types, and the modifiers are held until the app has had it.
        repeat {
            try? await Task.sleep(for: .milliseconds(5))
        } while app.nextEvent(matching: [.keyDown, .keyUp], until: nil, inMode: .default, dequeue: false) != nil
        app.tellKey()
    }

    private static func flags(_ chord: KeyChord) -> NSEvent.ModifierFlags {
        var flags: NSEvent.ModifierFlags = []
        for modifier in chord.modifiers {
            switch modifier {
            case .control: flags.insert(.control)
            case .option: flags.insert(.option)
            case .shift: flags.insert(.shift)
            case .command: flags.insert(.command)
            }
        }
        // As the keyboard sends them.
        switch chord.key {
        case .up, .down, .left, .right: flags.formUnion([.function, .numericPad])
        case .home, .end, .pageUp, .pageDown, .forwardDelete: flags.insert(.function)
        default: if chord.key.isFunctionKey { flags.insert(.function) }
        }
        return flags
    }

    /// What a key's event carries.
    private static func characters(_ key: Key, shift: Bool) -> String {
        func function(_ code: Int) -> String { UnicodeScalar(code).map { String($0) } ?? "" }
        switch key {
        case .return: return "\r"
        case .tab: return shift ? "\u{19}" : "\t"
        case .space: return " "
        case .delete: return "\u{7F}"
        case .escape: return "\u{1B}"
        case .forwardDelete: return function(NSDeleteFunctionKey)
        case .up: return function(NSUpArrowFunctionKey)
        case .down: return function(NSDownArrowFunctionKey)
        case .left: return function(NSLeftArrowFunctionKey)
        case .right: return function(NSRightArrowFunctionKey)
        case .home: return function(NSHomeFunctionKey)
        case .end: return function(NSEndFunctionKey)
        case .pageUp: return function(NSPageUpFunctionKey)
        case .pageDown: return function(NSPageDownFunctionKey)
        default:
            if let index = Key.functionKeys.firstIndex(of: key) { return function(NSF1FunctionKey + index) }
            let character = key.usCharacter.map(String.init) ?? ""
            return shift ? character.uppercased() : character
        }
    }

    // MARK: The pointer

    /// The window on top, and `target` in its own space (from the bottom left).
    private func place(_ target: Step.Target) async throws(Problem) -> (NSWindow, CGPoint) {
        guard let window = app.keyWindow else { throw .noWindow }
        let size = window.frame.size
        let point: CGPoint
        switch target {
        case .point(let at): point = at
        case .element(let label):
            let found = await elements(in: window)
            guard let element = Self.match(label, in: found) else {
                let near = found.map(\.label).filter { $0.localizedCaseInsensitiveContains(label) }
                throw .noElement(label, near: Array(near.prefix(5)))
            }
            point = CGPoint(x: element.frame.midX, y: element.frame.midY)
        }
        guard CGRect(origin: .zero, size: size).contains(point) else { throw .outside(point, size) }
        return (window, CGPoint(x: point.x, y: size.height - point.y))
    }

    /// The element labeled exactly `label`, a control before a text; else the only one whose label has it (a session's
    /// card is labeled with everything on it).
    static func match(_ label: String, in elements: [ScreenElement]) -> ScreenElement? {
        let exact = elements.filter { $0.label == label }
        if let control = exact.first(where: { $0.role != "statictext" }) ?? exact.first { return control }
        let having = elements.filter { $0.label.localizedCaseInsensitiveContains(label) }
        return having.count == 1 ? having[0] : nil
    }

    func elements(in window: NSWindow) async -> [ScreenElement] {
        ScreenElement.startDescribing()
        for _ in 0..<5 {
            window.layOut()
            try? await Task.sleep(for: .milliseconds(20))
        }
        return ScreenElement.all(in: window)
    }

    private func mouse(_ type: NSEvent.EventType, at point: CGPoint, in window: NSWindow, clicks: Int) -> NSEvent {
        let pressure: Float =
            switch type {
            case .leftMouseDown, .rightMouseDown: 1
            default: 0
            }
        guard
            let event = NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: clicks,
                pressure: pressure)
        else { preconditionFailure("NSEvent couldn't make a mouse event") }
        return event
    }

    /// Moves the pointer: the tracking areas it enters, leaves, and moves in hear it, as they do from the window server.
    private func move(to point: CGPoint, in window: NSWindow) {
        let from = (window as? RenderWindow)?.pointer ?? CGPoint(x: -1, y: -1)
        (window as? RenderWindow)?.pointer = point
        guard let content = window.contentView else { return }
        let moved = mouse(.mouseMoved, at: point, in: window, clicks: 0)
        func visit(_ view: NSView) {
            guard !view.isHidden else { return }
            for area in view.trackingAreas {
                guard let owner = area.owner as? NSResponder else { continue }
                let rect = area.options.contains(.inVisibleRect) ? view.visibleRect : area.rect
                let was = rect.contains(view.convert(from, from: nil))
                let now = rect.contains(view.convert(point, from: nil))
                if area.options.contains(.mouseEnteredAndExited), was != now {
                    guard
                        let event = NSEvent.enterExitEvent(
                            with: now ? .mouseEntered : .mouseExited, location: point, modifierFlags: [],
                            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                            context: nil, eventNumber: 0, trackingNumber: unsafeBitCast(area, to: Int.self),
                            userData: nil)
                    else { continue }
                    if now { owner.mouseEntered(with: event) } else { owner.mouseExited(with: event) }
                }
                if area.options.contains(.mouseMoved), now { owner.mouseMoved(with: moved) }
            }
            for child in view.subviews { visit(child) }
        }
        visit(content)
    }

    /// The innermost scroll view at `point` with more to show above or below, in front of the others there. Found by its place: SwiftUI answers the hit
    /// test for its whole hosting view.
    private static func scroller(at point: CGPoint, in view: NSView) -> NSScrollView? {
        guard !view.isHidden, view.visibleRect.contains(view.convert(point, from: nil)) else { return nil }
        for child in view.subviews.reversed() {
            if let found = scroller(at: point, in: child) { return found }
        }
        guard let scroller = view as? NSScrollView, let document = scroller.documentView,
            document.frame.height > scroller.contentView.bounds.height
        else { return nil }
        return scroller
    }
}
