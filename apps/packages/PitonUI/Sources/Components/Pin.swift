import SwiftUI

/// A numbered mark on a picture or a page, and beside what's said about it in a list: a comment's. Filled in its role's
/// color; `selected` has a ring. Without a number it's one that has none yet.
struct PitonPin: View {
    let number: Int?
    var role: Role = .accent
    var selected = false
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    static let size: CGFloat = 22

    var body: some View {
        let colors = role.colors(theme)
        Group {
            if let number { Text("\(number)").monospacedDigit() } else { Image(systemName: "pencil") }
        }
        .font(typography.content(.label).weight(.semibold))
        .foregroundStyle(colors.onFill)
        .padding(.horizontal, theme.space.xs)
        .frame(minWidth: Self.size, minHeight: Self.size)
        .background(Capsule().fill(colors.fill))
        // Apart from whatever it's on.
        .overlay(Capsule().stroke(theme.base, lineWidth: 1.5))
        .overlay {
            if selected { Capsule().stroke(theme.accent.fg, lineWidth: 2).padding(-3) }
        }
        .fixedSize()
    }
}
