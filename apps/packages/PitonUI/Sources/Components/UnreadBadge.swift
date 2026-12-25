import SwiftUI

/// How many unread sessions something holds: a bell and the number, on the unread badge's red. Nothing at none.
struct UnreadCount: View {
    let count: Int
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        if count > 0 {
            HStack(spacing: 3) {
                Image(systemName: "bell.fill")
                Text("\(count)")
            }
            .font(typography.content(.label).weight(.semibold))
            .foregroundStyle(theme.color("unread.text.color"))
            .padding(.horizontal, theme.space.xs + 2)
            .padding(.vertical, 2)
            .background(Capsule().fill(theme.color("unread.background")))
            .fixedSize()
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(count) unread")
        }
    }
}

/// The bell of one unread session or chat, on the unread badge's red.
struct UnreadMark: View {
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: "bell.circle.fill")
            .resizable()
            .symbolRenderingMode(.palette)
            .foregroundStyle(theme.color("unread.text.color"), theme.color("unread.background"))
            .frame(width: 18, height: 18)
            .accessibilityLabel("Unread")
    }
}

/// The bell on the top trailing corner of an unread session's card, as the number sits on the app's icon. It takes no room
/// and moves nothing in the card. It stays inside a list row's own insets, which a row on touch clips to.
private struct UnreadBell: ViewModifier {
    let unread: Bool
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content.overlay(alignment: .topTrailing) {
            if unread {
                UnreadMark()
                    // Apart from the card it breaks out of.
                    .background(Circle().fill(theme.base).padding(-2))
                    .offset(x: 6, y: -4)
                    .allowsHitTesting(false)
            }
        }
    }
}

extension View {
    /// Marks a card unread with a bell on its corner.
    func unreadBell(_ unread: Bool) -> some View {
        modifier(UnreadBell(unread: unread))
    }
}
