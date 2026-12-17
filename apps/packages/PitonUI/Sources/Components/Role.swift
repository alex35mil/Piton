import PitonKit
import SwiftUI

/// What a component is colored with: one of the theme's roles (`color.<role>.fg/fill/on-fill`), or the quiet secondary
/// text color for something that only dismisses or informs.
enum Role: Equatable {
    case accent, success, info, warning, danger
    case quiet

    func colors(_ theme: Theme) -> RoleColors {
        switch self {
        case .accent: theme.accent
        case .success: theme.success
        case .info: theme.info
        case .warning: theme.warning
        case .danger: theme.danger
        case .quiet: RoleColors(fg: theme.secondary, fill: theme.secondary, onFill: theme.base)
        }
    }

    /// The symbol that marks something in this role: a banner's, a section header's.
    var symbol: String {
        switch self {
        case .danger: "exclamationmark.octagon"
        case .warning: "exclamationmark.triangle"
        case .success: "checkmark.circle"
        case .accent, .info, .quiet: "info.circle"
        }
    }

    /// A light wash of the role's color, behind a badge or a banner.
    func tint(_ theme: Theme) -> Color {
        colors(theme).fg.opacity(theme.number("tint.opacity"))
    }
}

extension Role {
    /// A conversation notice's role, by its level.
    init(_ level: NoticeLevel) {
        switch level {
        case .info: self = .info
        case .warning: self = .warning
        case .error: self = .danger
        }
    }
}
