import AppKit

/// What has the keyboard focus in a window, as the report says it.
enum Focus: CustomStringConvertible {
    /// Text being edited: its label or placeholder, what's typed, and the caret or the selection.
    case text(label: String?, text: String, selection: NSRange)
    /// Another view that takes keys: text selected in a message, or a SwiftUI view with the focus.
    case view(String)
    /// Nothing: keys go to the window's shortcuts alone.
    case none

    @MainActor
    init(in window: NSWindow) {
        switch window.firstResponder {
        case let editor as NSTextView where editor.isEditable:
            let field = editor.delegate as? NSTextField
            let label = [field?.placeholderString, field?.accessibilityLabel(), editor.accessibilityLabel()]
                .compactMap { $0 }.first { !$0.isEmpty }
            self = .text(label: label, text: editor.string, selection: editor.selectedRange())
        case nil: self = .none
        case .some(let responder):
            // SwiftUI's views have it through a view of SwiftUI's own; the focused one says so itself.
            if let focused = ScreenElement.all(in: window).first(where: \.focused) {
                self = .view(focused.description)
            } else if let view = responder as? NSView, view !== window.contentView {
                let label = view.accessibilityLabel() ?? ""
                self = .view(label.isEmpty ? String(describing: type(of: view)) : label)
            } else {
                self = .none
            }
        }
    }

    var description: String {
        switch self {
        case .text(let label, let text, let selection):
            let place =
                selection.length == 0
                ? "caret at \(selection.location)" : "selected \(selection.location)..<\(selection.upperBound)"
            return "text\(label.map { " \($0.debugDescription)" } ?? ""), \(text.debugDescription), \(place)"
        case .view(let name): return name
        case .none: return "nothing"
        }
    }
}
