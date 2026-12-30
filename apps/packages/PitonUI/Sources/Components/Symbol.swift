import SwiftUI

/// A component's system or custom symbol, drawn at `size` points in the foreground style.
enum PitonSymbol {
    case system(String)
    case robot
    /// Pi's logo.
    case pi
    case work(WorkSymbol)
    /// Clearing a session's flag: no system symbol is a dashed flag.
    case clearFlag
    /// Filtering: no system symbol is a funnel.
    case funnel

    @ViewBuilder func view(size: CGFloat, weight: Font.Weight = .regular) -> some View {
        switch self {
        case .system(let name): Image(systemName: name).font(.system(size: size, weight: weight))
        // Lifted by 2 of its 24 units: its weight sits low (a thin antenna over a heavy body), so centered it reads
        // lower than a system symbol beside the same text (checked rendered, next to `ellipsis.bubble`).
        case .robot: RobotMark(size: size).offset(y: -size * 2 / 24)
        case .pi: PiLogoShape().fill(.foreground).frame(width: size, height: size).accessibilityHidden(true)
        case .clearFlag: ClearFlagMark(size: size)
        case .funnel: FunnelMark(size: size)
        case .work(let mark): mark.fill(.foreground).frame(width: size, height: size).accessibilityHidden(true)
        }
    }
}
