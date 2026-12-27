import Foundation

/// The size a preview is looked at in.
public enum PreviewSize: String, Codable, Sendable, Hashable, CaseIterable {
    /// The room there is.
    case panel
    case wide
    case tablet
    case mobile

    public var title: String {
        switch self {
        case .panel: "Panel"
        case .wide: "Wide"
        case .tablet: "Tablet"
        case .mobile: "Mobile"
        }
    }

    /// The device's screen in points; nil for the panel's own.
    public var screen: CGSize? {
        switch self {
        case .panel: nil
        case .wide: CGSize(width: 1440, height: 900)
        case .tablet: CGSize(width: 820, height: 1180)
        case .mobile: CGSize(width: 390, height: 844)
        }
    }

    /// How it's drawn in `room`: laid out at its whole size, scaled down to fit, never up.
    public func fit(in room: CGSize) -> PreviewFit {
        guard let screen else { return PreviewFit(layout: room, scale: 1) }
        guard room.width > 0, room.height > 0 else { return PreviewFit(layout: screen, scale: 0) }
        let scale = min(1, room.width / screen.width, room.height / screen.height)
        // Drawn in whole points across: a page lays out at its frame's width over the scale, and a point lost would put it
        // under a breakpoint at the device's own width.
        return PreviewFit(layout: screen, scale: (screen.width * scale).rounded(.down) / screen.width)
    }
}

/// The size a page is laid out at, and what it's scaled by to be drawn.
public struct PreviewFit: Sendable, Hashable {
    public let layout: CGSize
    public let scale: Double

    public init(layout: CGSize, scale: Double) {
        self.layout = layout
        self.scale = scale
    }

    /// What it takes on screen: scaled, whole points across (`PreviewSize.fit`), which multiplying may miss by a hair.
    public var drawn: CGSize {
        guard scale != 1 else { return layout }
        return CGSize(width: (layout.width * scale).rounded(), height: layout.height * scale)
    }
}
