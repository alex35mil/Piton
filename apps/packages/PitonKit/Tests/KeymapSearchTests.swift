import Foundation
import Testing

@testable import PitonKit

private func seq(_ text: String) throws -> KeySequence { try KeySequence(parsing: text) }

/// The search: name words, modifier words and symbols, keys after a key term; both kinds must match.
@Test func theSearchMatchesNamesAndKeys() throws {
    let newSession = [try seq("command+n")]
    let closeWindow = [try seq("option+w w")]
    #expect(KeymapSearch("new").matches(title: "New Session", sequences: newSession))
    #expect(KeymapSearch("cmd").matches(title: "New Session", sequences: newSession))
    #expect(KeymapSearch("cmd n").matches(title: "New Session", sequences: newSession))
    #expect(!KeymapSearch("cmd shift").matches(title: "New Session", sequences: newSession))
    #expect(KeymapSearch("⌘N").matches(title: "New Session", sequences: newSession))
    #expect(KeymapSearch("⌘").matches(title: "New Session", sequences: newSession))
    #expect(KeymapSearch("opt w").matches(title: "Close", sequences: closeWindow))
    #expect(KeymapSearch("alt+w").matches(title: "Close", sequences: closeWindow))
    // Both kinds: the name and the key.
    #expect(KeymapSearch("session cmd").matches(title: "New Session", sequences: newSession))
    #expect(!KeymapSearch("stop cmd").matches(title: "New Session", sequences: newSession))
    // A letter alone is a name word.
    #expect(!KeymapSearch("n").keys.contains(.key(.n)))
    #expect(KeymapSearch("enter").keys == [.key(.return)])
    #expect(KeymapSearch("").isEmpty)
}
