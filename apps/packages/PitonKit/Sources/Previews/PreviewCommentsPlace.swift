import Foundation

/// Where the comments are in the Review Panel. It follows from the room and the size looked at alone, never from the comments:
/// nothing moves while one is written. Every number of it is here.
public enum PreviewCommentsPlace: Sendable, Hashable {
    /// A column at the page's trailing edge.
    case beside
    /// Under the page.
    case below

    /// The column's width.
    public static let width: Double = 340
    /// From this width on, a panel has room for both when the page is as large as the panel.
    public static let minimumPanel: Double = 1000
    /// The least they take below: a heading and a line under it.
    public static let leastHeight: Double = 64
    /// The most their list takes below, of the panel's height.
    public static let mostOfHeight: Double = 0.34

    /// In `room`, the page and the comments together, with the page looked at in `size`, `margin` points around it when that's
    /// a device's. A device's page is never drawn smaller beside them than above them. `covering`: the panel is over the
    /// conversation because it doesn't fit beside it.
    public init(in room: CGSize, at size: PreviewSize, margin: Double, covering: Bool) {
        guard !covering else {
            self = .below
            return
        }
        func scale(_ width: Double, _ height: Double) -> Double {
            size.fit(in: CGSize(width: width - 2 * margin, height: height - 2 * margin)).scale
        }
        switch size {
        case .panel: self = room.width >= Self.minimumPanel ? .beside : .below
        case .wide, .tablet, .mobile:
            let beside = scale(room.width - Self.width, room.height)
            self = beside > 0 && beside >= scale(room.width, room.height - Self.leastHeight) ? .beside : .below
        }
    }
}
