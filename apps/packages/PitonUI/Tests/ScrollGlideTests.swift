import Foundation
import Testing

@testable import PitonUI

/// Runs `glide` to rest at `rate` frames a second, adding `presses` (by frame), and returns each frame's step.
private func run(_ glide: ScrollGlide, rate: Double, presses: [Int: CGFloat] = [:]) -> [CGFloat] {
    var glide = glide
    var steps: [CGFloat] = []
    while steps.count < 2000 {
        if let press = presses[steps.count] { glide.distance += press }
        steps.append(glide.advance(by: 1 / rate))
        if glide.isSettled, steps.count > (presses.keys.max() ?? 0) { break }
    }
    steps.append(glide.distance)
    return steps
}

/// A step covers its distance, most of it in 0.2 s, never past it, whatever the frame rate.
@Test(arguments: [60.0, 120.0])
func aGlideCoversItsDistance(rate: Double) {
    let steps = run(ScrollGlide(distance: 300), rate: rate)
    #expect(abs(steps.reduce(0, +) - 300) < 0.001)
    #expect(steps.allSatisfy { $0 >= 0 }, "never back: no overshoot")
    let early = steps.prefix(Int(rate / 5)).reduce(0, +)
    #expect(early > 260)
    #expect(Double(steps.count) / rate < 0.7)
}

/// The motion doesn't depend on the frame rate: one long frame goes as far as many short ones.
@Test func framesOfAnyLengthAgree() {
    var one = ScrollGlide(distance: 300)
    var many = one
    let whole = one.advance(by: 0.1)
    let parts = (0..<10).map { _ in many.advance(by: 0.01) }.reduce(0, +)
    #expect(abs(whole - parts) < 0.001)
    #expect(abs(one.speed - many.speed) < 0.01)
}

/// A held key: the total is the sum of its steps, and once under way the motion is even, no frame much faster or slower
/// than another.
@Test func aHeldKeyMovesEvenly() throws {
    let presses = Dictionary(uniqueKeysWithValues: (0..<30).map { ($0 * 2, CGFloat(22)) })
    let steps = run(ScrollGlide(distance: 0), rate: 60, presses: presses)
    #expect(abs(steps.reduce(0, +) - 22 * 30) < 0.001)
    let held = steps[30..<58]
    #expect(try #require(held.max()) / #require(held.min()) < 1.5, "\(held)")
}

/// The opposite key turns the motion around without a jump: its speed carries over the press.
@Test func reversingKeepsTheSpeed() {
    var glide = ScrollGlide(distance: 300)
    _ = glide.advance(by: 0.05)
    let before = glide.advance(by: 0.001)
    glide.distance -= 600
    let after = glide.advance(by: 0.001)
    #expect(abs(after - before) < abs(before) * 0.2)
}
