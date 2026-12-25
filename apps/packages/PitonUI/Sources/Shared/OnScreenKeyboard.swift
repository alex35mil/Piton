#if os(iOS)
    import Observation
    import UIKit

    /// Whether the on-screen keyboard is up: a view short of room then shows less.
    @MainActor
    @Observable
    final class OnScreenKeyboard {
        static let shared = OnScreenKeyboard()

        private(set) var isUp = false

        @ObservationIgnored private var observers: [NSObjectProtocol] = []

        private init() {
            observers = [
                (UIResponder.keyboardWillShowNotification, true), (UIResponder.keyboardWillHideNotification, false),
            ].map { name, up in
                NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.isUp = up }
                }
            }
        }

        /// Hides it: whatever is being edited gives up its focus.
        func hide() {
            UIApplication.shared.sendAction(
                #selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        }
    }
#endif
