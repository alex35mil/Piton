import Foundation
import Testing

@testable import PitonKit

@Test func aFontSettingNamesItsFirstFamily() {
    #expect(ThemeFont.family(.string("Iosevka")) == "Iosevka")
    #expect(ThemeFont.family(.array([.string("Berkeley Mono"), .string("system-mono")])) == "Berkeley Mono")
    #expect(ThemeFont.family(.null) == nil)
    #expect(ThemeFont.family(.array([])) == nil)
    #expect(ThemeFont.text.key == "appearance.tokens.\"font.body.family\"")
}
