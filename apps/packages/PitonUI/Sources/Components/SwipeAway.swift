import SwiftUI

extension View {
    /// Hides a view that floats at the window's top when it's swiped up on touch: it follows the finger up and, let go
    /// far or fast enough, goes on up and fades, and then `hide` runs; otherwise it springs back. The swipe wins over the view's own buttons
    /// and taps, so one that starts on a button doesn't press it. VoiceOver gets the same as an action, Hide. On the Mac
    /// the view is left as is: it has a close button there.
    func pitonSwipeAway(_ hide: @escaping () -> Void) -> some View {
        #if os(iOS)
            modifier(SwipeAway(hide: hide))
        #else
            self
        #endif
    }
}

#if os(iOS)
    private struct SwipeAway: ViewModifier {
        let hide: () -> Void
        @State private var position: Position = .held(0)
        /// Whether a finger drags the view. A gesture state, so it also ends with a drag the system cancels.
        @GestureState private var dragging = false

        /// Where the view is, as an offset from its place.
        private enum Position {
            /// Under the finger, or at rest (0).
            case held(CGFloat)
            /// Let go for good, on its way up to an offset.
            case leaving(CGFloat)
        }

        /// How far up the drag has to be heading when it's let go: a short flick is enough.
        private static let distance: CGFloat = 30

        func body(content: Content) -> some View {
            content
                .offset(y: offset)
                .opacity(opacity)
                .highPriorityGesture(
                    DragGesture(minimumDistance: 10, coordinateSpace: .global)
                        .updating($dragging) { _, dragging, _ in dragging = true }
                        .onChanged { value in
                            switch position {
                            case .held: position = .held(min(0, value.translation.height))
                            case .leaving: break
                            }
                        }
                        .onEnded { value in
                            guard value.translation.height < 0,
                                value.predictedEndTranslation.height < -Self.distance
                            else { return }
                            // The point under the finger goes to the screen's top edge.
                            leave(to: -value.startLocation.y)
                        }
                )
                .onChange(of: dragging) { _, dragging in
                    guard !dragging else { return }
                    switch position {
                    case .held: withAnimation(.snappy(duration: 0.2)) { position = .held(0) }
                    case .leaving: break
                    }
                }
                .accessibilityAction(named: "Hide", hide)
        }

        private var offset: CGFloat {
            switch position {
            case .held(let offset), .leaving(let offset): offset
            }
        }

        private var opacity: Double {
            switch position {
            case .held: 1
            case .leaving: 0
            }
        }

        /// Moves the view out, and only then hides it, without an animation: hidden while it moves, its own removal
        /// would run beside this one and show it back in its place for a moment.
        private func leave(to offset: CGFloat) {
            withAnimation(.easeOut(duration: 0.2)) {
                position = .leaving(offset)
            } completion: {
                var still = Transaction()
                still.disablesAnimations = true
                withTransaction(still) { hide() }
            }
        }
    }
#endif
