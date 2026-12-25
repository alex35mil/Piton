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
    }
#endif
