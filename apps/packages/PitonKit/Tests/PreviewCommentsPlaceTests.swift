import Foundation
import Testing

@testable import PitonKit

private func place(_ width: Double, _ height: Double, _ size: PreviewSize, covering: Bool = false)
    -> PreviewCommentsPlace
{
    PreviewCommentsPlace(in: CGSize(width: width, height: height), at: size, margin: 16, covering: covering)
}

@Test func atThePanelsSizeCommentsAreBesideFromItsWidth() {
    #expect(place(999, 900, .panel) == .below && place(1000, 900, .panel) == .beside)
    #expect(place(1000, 300, .panel) == .beside, "its height says nothing")
}

/// Whatever the comments below take, from a line on, the page beside them is as large.
@Test(arguments: [PreviewSize.wide, .tablet, .mobile])
func aDevicesPageIsNeverSmallerBesideTheComments(_ size: PreviewSize) {
    var found: Set<PreviewCommentsPlace> = []
    for width in stride(from: 360.0, through: 2600, by: 20) {
        for height in stride(from: 300.0, through: 1400, by: 50) {
            let place = place(width, height, size)
            found.insert(place)
            guard place == .beside else { continue }
            let scale = { (width: Double, height: Double) in
                size.fit(in: CGSize(width: width - 32, height: height - 32)).scale
            }
            #expect(
                scale(width - PreviewCommentsPlace.width, height)
                    >= scale(width, height - PreviewCommentsPlace.leastHeight), "\(width) by \(height)")
        }
    }
    #expect(found == [.beside, .below])
}

/// An iPhone, or a window with no room for the conversation beside the panel.
@Test func overTheConversationCommentsAreBelow() {
    for size in PreviewSize.allCases { #expect(place(2000, 700, size, covering: true) == .below) }
}

@Test func beforeItsMeasuredCommentsAreBelow() {
    for size in PreviewSize.allCases { #expect(place(0, 0, size) == .below) }
}
