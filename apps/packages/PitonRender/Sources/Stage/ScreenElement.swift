import AppKit

/// Something on screen as an assistive app finds it: what steps name, and what `--elements` lists.
struct ScreenElement: CustomStringConvertible {
    let role: String
    let label: String
    let value: String?
    /// In points from the window's top-left corner.
    let frame: CGRect
    let focused: Bool

    var description: String {
        let value = value.map { " = \($0.debugDescription)" } ?? ""
        let place = "\(Int(frame.minX)),\(Int(frame.minY)) \(Int(frame.width))x\(Int(frame.height))"
        return "\(role) \(label.debugDescription)\(value) at \(place)"
    }

    /// SwiftUI describes its views only once an assistive app asks, which sets this attribute through the old informal
    /// protocol: sent by name, as the declared method is deprecated.
    @MainActor
    static func startDescribing() {
        NSApplication.shared.perform(
            NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber,
            with: "AXEnhancedUserInterface")
    }

    /// Everything in `window` with a label or a value, from the top, each once.
    @MainActor
    static func all(in window: NSWindow) -> [ScreenElement] {
        guard let content = window.contentView else { return [] }
        var found: [ScreenElement] = []
        var seen: Set<ObjectIdentifier> = []
        // SwiftUI's elements answer the accessibility messages without declaring the protocol.
        func visit(_ element: AnyObject) {
            guard seen.insert(ObjectIdentifier(element)).inserted else { return }
            if let read = read(element, in: window) { found.append(read) }
            for child in element.accessibilityChildren?() ?? [] { visit(child as AnyObject) }
        }
        visit(content)
        return found.sorted { ($0.frame.minY, $0.frame.minX) < ($1.frame.minY, $1.frame.minX) }
    }

    @MainActor
    private static func read(_ element: AnyObject, in window: NSWindow) -> ScreenElement? {
        let value: String? =
            switch (element as? NSObject)?.accessibilityValueIfAny {
            case let text as String where !text.isEmpty: text
            case let number as NSNumber: number.stringValue
            default: nil
            }
        let label = [element.accessibilityLabel?(), element.accessibilityTitle?(), value].compactMap { $0 }
            .first { !$0.isEmpty }
        guard let label, let onScreen = element.accessibilityFrame?(), onScreen.width > 0, onScreen.height > 0 else {
            return nil
        }
        let place = window.convertFromScreen(onScreen)
        let role = element.accessibilityRole?()?.rawValue.replacing("AX", with: "").lowercased() ?? "element"
        return ScreenElement(
            role: role, label: label, value: value == label ? nil : value,
            frame: CGRect(
                x: place.minX, y: window.frame.height - place.maxY, width: place.width, height: place.height),
            focused: element.isAccessibilityFocused?() ?? false)
    }
}

extension NSObject {
    fileprivate var accessibilityValueIfAny: Any? {
        let selector = #selector(NSAccessibilityProtocol.accessibilityValue)
        guard responds(to: selector) else { return nil }
        return perform(selector)?.takeUnretainedValue()
    }
}
