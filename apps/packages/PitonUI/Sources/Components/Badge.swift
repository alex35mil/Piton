import SwiftUI

/// How a badge writes its text.
enum BadgeLettering {
    /// A label: uppercase, spaced (`host`, `draft`, a status).
    case label
    /// A name kept as written, cut in the middle when it doesn't fit (a branch: case matters).
    case verbatim
}

/// A short label in a role's color on its tint: `host`, `sandbox`, a tracker reference, `draft`, a branch. `size` is its
/// text's size: the label size by default; a badge that is a row's name (a preset in Settings) takes the row's.
struct PitonBadge: View {
    let text: String
    var role: Role = .quiet
    var systemImage: String?
    var lettering: BadgeLettering = .label
    var size: TextSize = .label
    @Environment(\.theme) private var theme

    init(
        _ text: String, role: Role = .quiet, systemImage: String? = nil, lettering: BadgeLettering = .label,
        size: TextSize = .label
    ) {
        self.text = text
        self.role = role
        self.systemImage = systemImage
        self.lettering = lettering
        self.size = size
    }

    var body: some View {
        HStack(spacing: theme.space.xs) {
            if let systemImage { Image(systemName: systemImage) }
            Text(text).lineLimit(1).truncationMode(.middle)
        }
        .font(theme.typography.data(size))
        .tracking(tracking)
        .textCase(textCase)
        .foregroundStyle(role.colors(theme).fg)
        // Its room grows with its text: the label size's 6 and 2 pt.
        .padding(.horizontal, (theme.space.xs + 2) * scale)
        .padding(.vertical, 2 * scale)
        .pitonShape(.s, fill: role.tint(theme), border: .clear, borderWidth: 0)
    }

    /// Its size against the label size.
    private var scale: CGFloat {
        let label = theme.typography.points(.label)
        return label > 0 ? theme.typography.points(size) / label : 1
    }

    private var tracking: CGFloat {
        switch lettering {
        case .label: theme.labelTracking / 2
        case .verbatim: 0
        }
    }

    private var textCase: Text.Case? {
        switch lettering {
        case .label: .uppercase
        case .verbatim: nil
        }
    }
}
