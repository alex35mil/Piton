import Foundation

/// The motion of a keyboard scroll: a critically damped spring pulling the distance left to zero. A press during it adds
/// to the distance and keeps the speed, so a held key moves evenly and the total is the sum of its steps. It holds a
/// distance, not a target: the content's offsets can change under it (rows measured, older history landing).
struct ScrollGlide: Equatable {
    /// How far is left, up when negative.
    var distance: CGFloat
    /// Points a second, up when negative.
    var speed: CGFloat = 0

    /// The spring's angular frequency: nine tenths of a step pass in about 0.2 s.
    private static let stiffness: CGFloat = 20

    /// Moves on by `elapsed` seconds, exactly at any frame rate, and says how far that was.
    mutating func advance(by elapsed: TimeInterval) -> CGFloat {
        let time = CGFloat(max(elapsed, 0))
        let pull = Self.stiffness * distance - speed
        let decay = exp(-Self.stiffness * time)
        let left = (distance + pull * time) * decay
        speed = (speed + Self.stiffness * pull * time) * decay
        let step = distance - left
        distance = left
        return step
    }

    /// Close and slow enough that the rest wouldn't show.
    var isSettled: Bool { abs(distance) < 0.5 && abs(speed) < 20 }
}
