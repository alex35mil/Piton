import Foundation
import Testing

@testable import PitonKit

@Test func aDeviceIsScaledDownToFitNeverUp() {
    let mobile = PreviewSize.mobile.fit(in: CGSize(width: 600, height: 422))
    #expect(mobile.layout == CGSize(width: 390, height: 844) && mobile.scale == 0.5)
    #expect(mobile.drawn == CGSize(width: 195, height: 422))
    #expect(PreviewSize.mobile.fit(in: CGSize(width: 2000, height: 2000)).scale == 1)
    // The narrower side decides.
    #expect(PreviewSize.wide.fit(in: CGSize(width: 720, height: 900)).scale == 0.5)
    let tablet = PreviewSize.tablet.fit(in: CGSize(width: 500, height: 500)).drawn
    #expect(tablet.width == 347 && tablet.height <= 500, "whole points across")
}

@Test func thePanelsOwnSizeIsTheRoom() {
    let room = CGSize(width: 511, height: 700)
    #expect(PreviewSize.panel.fit(in: room) == PreviewFit(layout: room, scale: 1))
    #expect(PreviewSize.wide.fit(in: .zero).scale == 0, "not measured yet: nothing drawn")
}
