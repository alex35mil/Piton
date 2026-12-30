import SwiftUI

/// A numbered mark on a picture or a page, and beside what's said about it in a list: a comment's. `form` tells two kinds
/// apart by shape, not color alone; `selected` has a ring. Without a number it's one that has none yet.
struct PitonPin: View {
    enum Form: Equatable {
        /// The accent's fill.
        case filled
        /// Only an outline, over the page's own surface: its number reads on whatever it's on.
        case outlined
    }

    let number: Int?
    var form = Form.filled
    var selected = false
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    static let size: CGFloat = 22

    var body: some View {
        Group {
            if let number { Text("\(number)").monospacedDigit() } else { Image(systemName: "pencil") }
        }
        .font(typography.content(.label).weight(.semibold))
        .foregroundStyle(text)
        .padding(.horizontal, theme.space.xs)
        .frame(minWidth: Self.size, minHeight: Self.size)
        // Rings are fills one inside another: stroked, a capsule this small has flat edges.
        .background {
            switch form {
            case .filled: disc(theme.accent.fill)
            case .outlined: disc(theme.base, inset: 1.5).background(disc(theme.secondary))
            }
        }
        // Apart from whatever it's on, and from its ring.
        .background(disc(theme.base, inset: -1.5))
        .background { if selected { disc(theme.base, inset: -2.5).background(disc(theme.accent.fg, inset: -4.5)) } }
        .fixedSize()
    }

    private func disc(_ color: Color, inset: CGFloat = 0) -> some View {
        Capsule(style: .circular).fill(color).padding(inset)
    }

    private var text: Color {
        switch form {
        case .filled: theme.accent.onFill
        case .outlined: theme.text
        }
    }
}
