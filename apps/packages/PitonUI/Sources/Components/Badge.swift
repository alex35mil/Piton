import SwiftUI

/// How a badge writes its text.
enum BadgeLettering {
    /// A label: uppercase, spaced (`host`, `draft`, a status).
    case label
    /// A name kept as written, cut in the middle when it doesn't fit (a branch: case matters).
    case verbatim
}

/// How a badge stands on its surface.
enum BadgeForm {
    /// On its role's tint.
    case filled
    /// A dashed outline around dim text: something that's there but off.
    case off
    /// An outline around dim text: a note beside what's read, such as where it is.
    case outlined
}

/// A short label in a role's color on its tint: `host`, `sandbox`, a tracker reference, `draft`, a branch.
/// `color` is its own in place of its role's (a flag's). `size` is its text's size: the label size by default; a badge that is a row's name (a preset in Settings) takes the row's.
struct PitonBadge: View {
    let text: String
    var role: Role = .quiet
    var systemImage: String?
    var lettering: BadgeLettering = .label
    var size: TextSize = .label
    var form: BadgeForm = .filled
    /// Its symbol's own color (a warning mark in a quiet badge); none, the text's.
    var symbolTint: Color?
    var color: Color?
    @Environment(\.theme) private var theme

    init(
        _ text: String, role: Role = .quiet, systemImage: String? = nil, lettering: BadgeLettering = .label,
        size: TextSize = .label, form: BadgeForm = .filled, symbolTint: Color? = nil, color: Color? = nil
    ) {
        self.text = text
        self.role = role
        self.systemImage = systemImage
        self.lettering = lettering
        self.size = size
        self.form = form
        self.symbolTint = symbolTint
        self.color = color
    }

    var body: some View {
        HStack(spacing: theme.space.xs) {
            if let systemImage { Image(systemName: systemImage).foregroundStyle(symbolTint ?? textColor) }
            Text(text).lineLimit(1).truncationMode(.middle)
        }
        .font(theme.typography.data(size))
        .tracking(tracking)
        .textCase(textCase)
        .foregroundStyle(textColor)
        // Its room grows with its text: the label size's 6 and 2 pt.
        .padding(.horizontal, (theme.space.xs + 2) * scale)
        .padding(.vertical, 2 * scale)
        .pitonShape(.s, fill: fill, border: .clear, borderWidth: 0)
        .overlay {
            switch form {
            case .filled: EmptyView()
            case .off:
                PitonShape(.s, in: theme)
                    .stroke(theme.dim.opacity(0.5), style: StrokeStyle(lineWidth: theme.borderWidth, dash: [3, 2]))
            case .outlined: PitonShape(.s, in: theme).stroke(theme.dim.opacity(0.5), lineWidth: theme.borderWidth)
            }
        }
    }

    private var textColor: Color {
        switch form {
        case .filled: color ?? role.colors(theme).fg
        case .off, .outlined: theme.dim
        }
    }

    private var fill: Color {
        switch form {
        case .filled: color?.opacity(theme.number("tint.opacity")) ?? role.tint(theme)
        case .off, .outlined: .clear
        }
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
