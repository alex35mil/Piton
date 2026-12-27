import Foundation
import Testing

@testable import PitonKit

private func marked(_ matcher: TextMatcher, _ text: String) -> [String] {
    matcher.ranges(in: text).map { (text as NSString).substring(with: $0) }
}

@Test func aPhraseIsMarkedAsTypedInAnyCase() {
    #expect(marked(.phrase("fire wall"), "Fire Wall, firewall, FIRE WALL") == ["Fire Wall", "FIRE WALL"])
    #expect(marked(.phrase("aa"), "aaaaa") == ["aa", "aa"])
    #expect(marked(.phrase("foo.bar("), "foo.bar(1) fooxbar(") == ["foo.bar("])
    #expect(marked(.phrase("e"), "é e") == ["e"], "an accent counts, as the host counts it")
    #expect(marked(.phrase(""), "text").isEmpty)
}

@Test func wordsAreMarkedFromTheirStart() {
    #expect(marked(.words(["sign", "fire"]), "Firewall signing: unsigned, re-sign") == ["Fire", "sign", "sign"])
    #expect(marked(.words(["ete"]), "un été") == ["été"])
    #expect(marked(.words(["sign", "signing"]), "signing") == ["signing"], "the longer of two at one place")
    #expect(marked(.words([]), "text").isEmpty)
}
