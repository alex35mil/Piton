import SwiftUI

/// A state as a dot in its color, glowing as much as the palette says, or as a pause mark for what waits for its next turn.
struct PitonStatusDot: View {
    enum Mark {
        case dot, paused
    }

    /// The width every mark takes in a list, so what follows lines up whatever the mark.
    static let markWidth: CGFloat = 11

    let color: Color
    let label: String
    var mark = Mark.dot
    @Environment(\.theme) private var theme

    var body: some View {
        Group {
            switch mark {
            case .dot:
                Circle()
                    .fill(color)
                    .frame(width: 6, height: 6)
                    .shadow(color: color.opacity(theme.glow), radius: 3)
            case .paused:
                Image(systemName: "pause.circle")
                    .resizable()
                    .frame(width: Self.markWidth, height: Self.markWidth)
                    .foregroundStyle(color)
            }
        }
        .accessibilityLabel(label)
    }
}
