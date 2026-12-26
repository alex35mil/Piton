import SwiftUI

#if os(iOS)
    import UIKit
#endif

extension View {
    /// Lets the conversation's history take the focus away, as what has it (`Focus`) calls for.
    ///
    /// - A field (the prompt box's): a tap on the history hides the on-screen keyboard at once (a control tapped still
    ///   does its own thing), and a drag that starts in it hides the keyboard once the finger reaches `edge` (the prompt
    ///   box's top, in global coordinates) or goes below it, over the keyboard included. Only focus goes: the prompt box
    ///   keeps its text. With a hardware keyboard connected (an iPad's) focus stays where it is and the keys keep working.
    /// - A message's text, which has the focus while some of it is selected: a tap anywhere else on the history ends the
    ///   selection. A tap in that text is the text view's own, and a drag may be the selection's handle or a scroll, so
    ///   both leave it alone.
    ///
    /// UIKit recognizers, not SwiftUI's: SwiftUI's tap over selectable text waits out a possible double tap, and the
    /// system's interactive dismissal starts only where the finger meets the keyboard itself, past a box that isn't an
    /// input accessory. Both run alongside every other gesture and never hold one back.
    ///
    /// The Mac has no on-screen keyboard, and its text views end their own selections: nothing changes there.
    func releasesFocus(below edge: CGFloat) -> some View {
        modifier(FocusRelease(edge: edge))
    }
}

private struct FocusRelease: ViewModifier {
    let edge: CGFloat

    func body(content: Content) -> some View {
        #if os(iOS)
            // The system's own dismissal is off, so it doesn't race these.
            content
                .scrollDismissesKeyboard(.never)
                .gesture(HistoryTap())
                .gesture(HistoryDrag(edge: edge))
        #else
            content
        #endif
    }
}

#if os(iOS)
    /// What has the focus as the history is touched.
    @MainActor
    private enum Focus {
        /// A message's text, some of it selected.
        case message(TextKitView)
        /// The prompt box's field, or another one: what the on-screen keyboard types into.
        case field(UIResponder)

        /// What has it now; nil when nothing does.
        static var current: Focus? {
            guard let responder = UIResponder.current else { return nil }
            return if let text = responder as? TextKitView { .message(text) } else { .field(responder) }
        }

        /// A tap on the history, which touched `view`. By the view, not the place: a selection's handles reach past their
        /// text, and moving one a little is a tap too.
        func tapped(_ view: UIView?) {
            switch self {
            case .message(let text):
                if Self.text(around: view) !== text { text.resignFirstResponder() }
            case .field(let field):
                Self.hideKeyboard(of: field)
            }
        }

        /// The text `view` is in: the closest one, as a code block's text sits inside its message's.
        private static func text(around view: UIView?) -> TextKitView? {
            var next = view
            while let current = next {
                if let text = current as? TextKitView { return text }
                next = current.superview
            }
            return nil
        }

        /// A drag from the history reached the prompt box.
        func draggedToBox() {
            switch self {
            case .message: break
            case .field(let field): Self.hideKeyboard(of: field)
            }
        }

        /// Only while there's an on-screen keyboard to hide, with no hardware keyboard.
        private static func hideKeyboard(of field: UIResponder) {
            switch HardwareKeyboard.shared.state {
            case .absent: field.resignFirstResponder()
            case .connected: break
            }
        }
    }

    /// Recognizes alongside everything and waits for nothing, so the history's own gestures (scrolling, buttons, links,
    /// text selection) run as before.
    private final class Alongside: NSObject, UIGestureRecognizerDelegate {
        /// The view the last touch landed on.
        private(set) weak var touched: UIView?

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            touched = touch.view
            return true
        }

        func gestureRecognizer(
            _ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
        ) -> Bool { true }

        func gestureRecognizer(
            _ recognizer: UIGestureRecognizer, shouldRequireFailureOf other: UIGestureRecognizer
        ) -> Bool { false }
    }

    /// A single tap anywhere on the history.
    private struct HistoryTap: UIGestureRecognizerRepresentable {
        func makeCoordinator(converter: CoordinateSpaceConverter) -> Alongside { Alongside() }

        func makeUIGestureRecognizer(context: Context) -> UITapGestureRecognizer {
            let tap = UITapGestureRecognizer()
            tap.delegate = context.coordinator
            tap.cancelsTouchesInView = false
            return tap
        }

        func handleUIGestureRecognizerAction(_ recognizer: UITapGestureRecognizer, context: Context) {
            guard recognizer.state == .ended else { return }
            Focus.current?.tapped(context.coordinator.touched)
        }
    }

    /// A drag from the history, once the finger reaches `edge` or goes below it.
    private struct HistoryDrag: UIGestureRecognizerRepresentable {
        let edge: CGFloat

        func makeCoordinator(converter: CoordinateSpaceConverter) -> Alongside { Alongside() }

        func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
            let pan = UIPanGestureRecognizer()
            pan.delegate = context.coordinator
            pan.cancelsTouchesInView = false
            pan.maximumNumberOfTouches = 1
            return pan
        }

        func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
            switch recognizer.state {
            case .began, .changed:
                // Once the field has let go, nothing has the focus and the rest of the drag does nothing.
                guard edge > 0, context.converter.location(in: .global).y >= edge else { return }
                Focus.current?.draggedToBox()
            case .possible, .ended, .cancelled, .failed: break
            @unknown default: break
            }
        }
    }
#endif
