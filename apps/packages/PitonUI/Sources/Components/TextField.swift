import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Piton's text field: the theme's field surface and shape, with a focus ring while it has focus. `axis: .vertical`
/// grows with its text (`lines` bounds it), then scrolls (`scrollsOverflow`). Monospaced with `mono`, for patterns and
/// commands, which are taken exactly as typed (`typedExactly`). With `focusOnAppear`, it takes keyboard focus when it appears (a dialog's only field).
/// `focus` is for a view that moves the focus itself: the field takes it or gives it up as that says, and tells it when
/// a click does. `inPlace`: text edited where it's shown, at that size, with no surface of its own, so nothing moves as
/// it becomes a field; what's around it says it's being edited.
struct PitonTextField: View {
    let placeholder: String
    @Binding var text: String
    var axis: Axis = .horizontal
    var lines: ClosedRange<Int> = 1...1
    var mono = false
    var focusOnAppear = false
    var focus: Binding<Bool>?
    var inPlace: TextSize?
    @FocusState private var focused: Bool
    @Environment(\.theme) private var theme

    init(
        _ placeholder: String, text: Binding<String>, axis: Axis = .horizontal, lines: ClosedRange<Int> = 1...1,
        mono: Bool = false, focusOnAppear: Bool = false, focus: Binding<Bool>? = nil, inPlace: TextSize? = nil
    ) {
        self.focus = focus
        self.inPlace = inPlace
        self.placeholder = placeholder
        _text = text
        self.axis = axis
        self.lines = lines
        self.mono = mono
        self.focusOnAppear = focusOnAppear
    }

    var body: some View {
        TextField("", text: $text, prompt: nil, axis: axis)
            .lineLimit(lines)
            .textFieldStyle(.plain)
            .foregroundStyle(theme.text)
            .focused($focused)
            .typedExactly(mono)
            .drawnPlaceholder(placeholder, shown: text.isEmpty, lines: lines.upperBound)
            .font(font)
            .scrollsOverflow(axis == .vertical)
            .modifier(FieldLook(focused: focused, inPlace: inPlace != nil))
            .task {
                guard focusOnAppear else { return }
                // The field joins the window a moment after it appears.
                await Task.yield()
                focused = true
            }
            .onChange(of: focused) { _, now in
                if let focus, focus.wrappedValue != now { focus.wrappedValue = now }
            }
            .onChange(of: focus?.wrappedValue, initial: true) { _, wanted in
                guard let wanted, wanted != focused else { return }
                Task {
                    await Task.yield()
                    guard focus?.wrappedValue == wanted else { return }
                    focused = wanted
                    if wanted { await TextEditing.caretToEnd() }
                }
            }
    }
}

extension PitonTextField {
    fileprivate var font: Font {
        if let inPlace { return theme.typography.content(inPlace) }
        return mono ? theme.typography.data(.callout) : theme.typography.content()
    }
}

/// A field on its surface, or in place of the text it edits.
private struct FieldLook: ViewModifier {
    let focused: Bool
    let inPlace: Bool

    func body(content: Content) -> some View {
        if inPlace { content } else { content.fieldSurface(focused: focused) }
    }
}

/// What the keys do in the text being edited, through the platform's own text editing, so the caret and undo stay native.
@MainActor
enum TextEditing {
    /// Breaks the line at the caret.
    static func insertNewline() {
        #if os(macOS)
            // A field editor ends editing on a plain newline; this is the action Option+Return sends.
            editor?.insertNewlineIgnoringFieldEditor(nil)
        #else
            // UIKit's text input takes the newline as typed text from the first responder.
            UIApplication.shared.sendAction(#selector(UIKeyInput.insertText(_:)), to: nil, from: "\n", for: nil)
        #endif
    }

    #if os(macOS)
        /// The text being edited in the key window.
        private static var editor: NSTextView? {
            let window = NSApp?.windows.last { $0.isKeyWindow && $0.firstResponder is NSTextView }
            return (window?.firstResponder as? NSTextView).flatMap { $0.isEditable ? $0 : nil }
        }
    #endif

    /// Puts the caret after the text of the field that's taking the focus. On the Mac a field that takes it from code
    /// selects all its text, and the first key would replace it.
    static func caretToEnd() async {
        #if os(macOS)
            // The field has its editor a moment after it's told to take the focus.
            for _ in 0..<25 {
                try? await Task.sleep(for: .milliseconds(4))
                guard let editor, editor.isFieldEditor else { continue }
                let end = (editor.string as NSString).length
                // A caret the user placed meanwhile stays.
                if editor.selectedRange() == NSRange(location: 0, length: end) {
                    editor.setSelectedRange(NSRange(location: end, length: 0))
                }
                return
            }
        #endif
    }

    /// Whether an input method is composing in the focused field: its text isn't the field's yet.
    static var isComposing: Bool {
        #if os(macOS)
            (NSApp?.keyWindow?.firstResponder as? NSTextInputClient)?.hasMarkedText() ?? false
        #else
            (UIResponder.current as? UITextInput)?.markedTextRange != nil
        #endif
    }

    /// Whether the caret is on `text`'s last line (`down`) or its first, so an arrow has no line to go to. On iOS only a
    /// text of one line counts: its keys are registered before one is pressed, without the caret.
    static func caretLeaves(_ text: String, down: Bool) -> Bool {
        guard text.contains("\n") else { return true }
        #if os(macOS)
            guard let editor else { return true }
            let range = editor.selectedRange()
            let all = editor.string as NSString
            let rest =
                down
                ? all.substring(from: min(range.upperBound, all.length))
                : all.substring(to: min(range.location, all.length))
            return !rest.contains("\n")
        #else
            return false
        #endif
    }
}

/// A search field: a magnifier, the query, and a clear button once there's text. The picker's and menus' field. It
/// has focus while `focus` is `equals`.
struct PitonSearchField<Focus: Hashable>: View {
    let placeholder: String
    @Binding var text: String
    var focus: FocusState<Focus>.Binding
    let equals: Focus
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.s) {
            Image(systemName: "magnifyingglass").foregroundStyle(theme.dim)
            TextField("", text: $text, prompt: nil)
                .textFieldStyle(.plain)
                .foregroundStyle(theme.text)
                .focused(focus, equals: equals)
                .drawnPlaceholder(placeholder, shown: text.isEmpty)
                .font(theme.typography.content())
            if !text.isEmpty {
                Button("Clear", systemImage: "xmark.circle.fill") { text = "" }
                    .labelStyle(.iconOnly)
                    .buttonStyle(PitonButton(.bare, role: .quiet))
            }
        }
    }
}

/// A field's placeholder, drawn behind it instead of by the field: AppKit's own moves a point or two when the field
/// takes focus, and is drawn in the text's color. In the font set outside it, like the field's text.
private struct DrawnPlaceholder: ViewModifier {
    let placeholder: String
    let shown: Bool
    let lines: Int
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content
            .accessibilityLabel(placeholder)
            // Where the text starts: a field of several lines has it at its top.
            .background(alignment: lines > 1 ? .topLeading : .leading) {
                if shown {
                    Text(placeholder)
                        .foregroundStyle(theme.dim)
                        .lineLimit(lines)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
    }
}

extension View {
    fileprivate func drawnPlaceholder(_ placeholder: String, shown: Bool, lines: Int = 1) -> some View {
        modifier(DrawnPlaceholder(placeholder: placeholder, shown: shown, lines: lines))
    }

    /// A field whose text means something to a program (a command, a path): on iOS the keyboard changes nothing in it, no
    /// capitals, corrections, or curly quotes and long dashes for the ones typed. The Mac's fields don't.
    @ViewBuilder
    fileprivate func typedExactly(_ active: Bool) -> some View {
        #if os(macOS)
            self
        #else
            if active {
                textInputAutocapitalization(.never).autocorrectionDisabled().background(PlainPunctuation())
            } else {
                self
            }
        #endif
    }

    /// The field surface: the field's background and shape, its border, and the focus ring while `focused`.
    /// `padded: false` for content that brings its own room to the edges (a stepper's buttons).
    func fieldSurface(focused: Bool, padded: Bool = true) -> some View {
        modifier(FieldSurface(focused: focused, padded: padded))
    }

    /// A vertical text field whose text is taller than its line limit scrolls with the trackpad and the mouse wheel. On
    /// the Mac the field has no scroll view, so nothing in it takes a scroll and the one behind it (the conversation)
    /// moves instead; this scrolls the field's text while the pointer is over it, and leaves a scroll alone when the
    /// text fits. iOS fields scroll by drag already.
    @ViewBuilder
    func scrollsOverflow(_ active: Bool = true) -> some View {
        #if os(macOS)
            if active {
                background(OverflowScroll())
            } else {
                self
            }
        #else
            self
        #endif
    }
}

#if os(macOS)
    /// A view behind the field that watches the window's scroll events while it's in a window. An event over it scrolls
    /// the text view's clip under the pointer: the field editor's, there while the field is edited (on the Mac an
    /// enabled prompt box always is). An unedited field has no field editor and draws its text from the top.
    private struct OverflowScroll: NSViewRepresentable {
        func makeNSView(context: Context) -> MonitorView { MonitorView() }
        func updateNSView(_ view: MonitorView, context: Context) {}

        final class MonitorView: NSView {
            private var monitor: Any?

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                guard let window else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [weak self, weak window] event in
                    guard let self, let window, event.window === window else { return event }
                    let handled = MainActor.assumeIsolated { self.scroll(event, in: window) }
                    return handled ? nil : event
                }
            }

            override func removeFromSuperview() {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                super.removeFromSuperview()
            }

            /// Clicks pass through to the field: the view only watches scrolls.
            override func hitTest(_ point: NSPoint) -> NSView? { nil }

            /// Scrolls the text under the pointer by the event, clamped to its top and bottom. Taken (true) whenever the
            /// text overflows, at an edge too, as a nested scroll view does, so a swipe over the field doesn't carry on
            /// into the conversation; passed on when the pointer isn't over the field, the text fits, or the scroll
            /// isn't vertical.
            private func scroll(_ event: NSEvent, in window: NSWindow) -> Bool {
                let location = event.locationInWindow
                guard event.scrollingDeltaY != 0, bounds.contains(convert(location, from: nil)),
                    let content = window.contentView,
                    let hit = content.hitTest(content.superview?.convert(location, from: nil) ?? location),
                    let clip = Self.textClip(above: hit), let text = clip.documentView as? NSTextView
                else { return false }
                let furthest = text.frame.height - clip.bounds.height
                guard furthest > 0 else { return false }
                // A trackpad's deltas are points; a mouse wheel's are lines.
                let delta =
                    event.hasPreciseScrollingDeltas
                    ? event.scrollingDeltaY
                    : event.scrollingDeltaY * (text.font.map { NSLayoutManager().defaultLineHeight(for: $0) } ?? 16)
                let y = min(max(clip.bounds.origin.y - delta, 0), furthest)
                if y != clip.bounds.origin.y {
                    clip.scroll(to: NSPoint(x: clip.bounds.origin.x, y: y))
                }
                return true
            }

            /// The clip view of the text view `view` is in: the hit view itself is the text view, or a view inside it.
            private static func textClip(above view: NSView) -> NSClipView? {
                var current: NSView? = view
                while let next = current {
                    if let clip = next as? NSClipView, clip.documentView is NSTextView { return clip }
                    current = next.superview
                }
                return nil
            }
        }
    }
#endif

private struct FieldSurface: ViewModifier {
    let focused: Bool
    let padded: Bool
    @Environment(\.theme) private var theme
    @Environment(\.surfaceLevel) private var level

    func body(content: Content) -> some View {
        content
            .padding(.horizontal, padded ? theme.length("field.padding.horizontal") : 0)
            .padding(.vertical, padded ? theme.length("field.padding.vertical") : 0)
            // Relative to what it's on: a step up from the page, a step down into a raised panel, so a field (and the
            // keycaps in it) reads on any surface. Its resting outline is its own fill unless a theme sets one.
            .pitonShape(
                .s, fill: fill,
                border: focused ? theme.color("field.focused.border.color") : border,
                borderWidth: focused ? theme.length("field.focused.border.width") : nil
            )
            // What's inside sits a step above the field: a keycap's fill reads against it.
            .environment(\.surfaceLevel, .base)
    }

    private var fill: Color {
        switch level {
        case .base: theme.color("field.background")
        case .raised, .overlay: theme.color("field.raised.background")
        }
    }

    private var border: Color {
        switch level {
        case .base: theme.color("field.border.color")
        case .raised, .overlay: theme.color("field.raised.border.color")
        }
    }
}

#if os(iOS)
    /// Turns smart quotes, dashes, and spacing off in the field it's behind: SwiftUI has no modifier for them. It finds the
    /// field's own view, the text input nearest in the views around it that covers it.
    struct PlainPunctuation: UIViewRepresentable {
        func makeUIView(context: Context) -> FinderView { FinderView() }
        func updateUIView(_ view: FinderView, context: Context) { view.setNeedsLayout() }

        final class FinderView: UIView {
            override init(frame: CGRect) {
                super.init(frame: frame)
                isUserInteractionEnabled = false
            }

            @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not from a nib") }

            override func didMoveToWindow() {
                super.didMoveToWindow()
                setNeedsLayout()
            }

            override func layoutSubviews() {
                super.layoutSubviews()
                guard window != nil else { return }
                var ancestor = superview
                while let view = ancestor {
                    if let field = field(in: view) { return plain(field) }
                    ancestor = view.superview
                }
            }

            private func field(in view: UIView) -> UIView? {
                switch view {
                case is UITextField, is UITextView:
                    let center = CGPoint(x: bounds.midX, y: bounds.midY)
                    return view.bounds.contains(convert(center, to: view)) ? view : nil
                default:
                    for child in view.subviews {
                        if let found = field(in: child) { return found }
                    }
                    return nil
                }
            }

            private func plain(_ field: UIView) {
                switch field {
                case let field as UITextField:
                    field.smartQuotesType = .no
                    field.smartDashesType = .no
                    field.smartInsertDeleteType = .no
                case let field as UITextView:
                    field.smartQuotesType = .no
                    field.smartDashesType = .no
                    field.smartInsertDeleteType = .no
                default: break
                }
            }
        }
    }
#endif
