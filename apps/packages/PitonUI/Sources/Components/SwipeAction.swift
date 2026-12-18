import SwiftUI

/// A trailing action revealed by swiping a view left on touch, as a list row's swipe action: the view slides over and
/// shows the action's button (its symbol on its role's fill); a tap on it runs it, a swipe back or a tap elsewhere on
/// the view hides it. On the Mac the view is left as is: its own controls offer the same action.
struct SwipeAction {
    let title: String
    let systemImage: String
    var role: Role = .danger
    let run: () -> Void
}

extension View {
    /// Reveals `action` when the view is swiped left on touch; nil: no swipe.
    func pitonSwipeAction(_ action: SwipeAction?) -> some View {
        #if os(iOS)
            modifier(SwipeReveal(action: action))
        #else
            self
        #endif
    }
}

#if os(iOS)
    private struct SwipeReveal: ViewModifier {
        let action: SwipeAction?
        @State private var offset: CGFloat = 0
        @State private var open = false
        @Environment(\.theme) private var theme

        /// How far the view slides to show the button.
        private static let width: CGFloat = 72

        func body(content: Content) -> some View {
            if let action {
                content
                    .offset(x: offset)
                    .background(alignment: .trailing) {
                        Button {
                            close()
                            action.run()
                        } label: {
                            Image(systemName: action.systemImage)
                                .foregroundStyle(action.role.colors(theme).onFill)
                                .frame(width: Self.width)
                                .frame(maxHeight: .infinity)
                                .background(action.role.colors(theme).fill)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(action.title)
                        .opacity(offset < 0 ? 1 : 0)
                    }
                    .clipped()
                    .simultaneousGesture(
                        DragGesture(minimumDistance: 12)
                            .onChanged { value in
                                // Mostly sideways only: a vertical drag is the page's scroll.
                                guard abs(value.translation.width) > abs(value.translation.height) else { return }
                                let base = open ? -Self.width : 0
                                offset = min(0, max(-Self.width, base + value.translation.width))
                            }
                            .onEnded { _ in
                                withAnimation(.snappy(duration: 0.2)) {
                                    open = offset < -Self.width / 2
                                    offset = open ? -Self.width : 0
                                }
                            }
                    )
                    .onTapGesture { if open { close() } }
            } else {
                content
            }
        }

        private func close() {
            withAnimation(.snappy(duration: 0.2)) {
                open = false
                offset = 0
            }
        }
    }
#endif
