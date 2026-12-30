/// Whether there are keys to press: always on the Mac, on iOS while a hardware keyboard is connected. What shows a key, or
/// the row the keys are on, does only then.
@MainActor
enum PhysicalKeys {
    static var present: Bool {
        #if os(macOS)
            true
        #else
            switch HardwareKeyboard.shared.state {
            case .connected: true
            case .absent: false
            }
        #endif
    }
}

#if os(iOS)
    import GameController
    import Observation
    import PitonKit

    /// Whether a hardware keyboard is connected (an iPad's, or one paired with an iPhone): what decides whether a view
    /// takes the keys itself or leaves the on-screen keyboard as it is. Follows keyboards as they connect and disconnect,
    /// so the views reading it update.
    @MainActor
    @Observable
    final class HardwareKeyboard {
        static let shared = HardwareKeyboard()

        enum State {
            case connected
            case absent
        }

        private(set) var state: State

        @ObservationIgnored private var observers: [NSObjectProtocol] = []
        /// The chords that ran since a key was last let go.
        @ObservationIgnored private var pressed: Set<KeyChord> = []
        /// Whether the keyboard has told of a key let go: one that never does can't say what's held.
        @ObservationIgnored private var tellsReleases = false

        private init() {
            state = Self.read()
            followReleases()
            observers = [Notification.Name.GCKeyboardDidConnect, .GCKeyboardDidDisconnect].map { name in
                NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated {
                        self?.state = Self.read()
                        self?.followReleases()
                    }
                }
            }
        }

        /// Notes that `chord` ran its shortcut, and says whether it only repeats: it ran before, and no key was let go since. A
        /// shortcut doesn't tell a key held down from one pressed again.
        func repeats(_ chord: KeyChord) -> Bool {
            !pressed.insert(chord).inserted && tellsReleases
        }

        private func followReleases() {
            pressed = []
            tellsReleases = false
            GCKeyboard.coalesced?.keyboardInput?.keyChangedHandler = { [weak self] _, _, _, down in
                guard !down else { return }
                MainActor.assumeIsolated {
                    self?.pressed = []
                    self?.tellsReleases = true
                }
            }
        }

        private static func read() -> State {
            GCKeyboard.coalesced == nil ? .absent : .connected
        }
    }
#endif
