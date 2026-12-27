import Testing

@testable import PitonKit

private func found(_ items: [FindMatch]) -> ConversationFind {
    var find = ConversationFind()
    _ = find.type("sign")
    find.answered(items)
    return find
}

/// The bar's summary after each step: what the user sees going up (`false`) and down.
private func summaries(_ find: inout ConversationFind, stepping steps: [Bool]) -> [String?] {
    steps.map { forward in
        _ = find.step(forward: forward)
        return find.summary
    }
}

private let three = [FindMatch(item: 4, count: 2), FindMatch(item: 9, count: 1)]

@Test func aNewTextStartsAtTheNewestMatchAndStepsWrap() {
    var find = found(three)
    #expect(find.summary == "3 of 3")
    #expect(find.matches?.place == ConversationFind.Place(item: 9, index: 0))
    #expect(summaries(&find, stepping: [false]) == ["2 of 3"])
    #expect(find.matches?.place == ConversationFind.Place(item: 4, index: 1))
    #expect(summaries(&find, stepping: [false, false, true]) == ["1 of 3", "3 of 3", "1 of 3"])
}

@Test func lookingAgainKeepsTheCurrentMatch() {
    var find = found(three)
    _ = find.step(forward: false)
    var looks = find.again()
    #expect(looks)
    #expect(find.summary == "2 of 3", "still shown meanwhile")
    looks = find.again()
    #expect(!looks, "the search there is goes on")
    find.answered(three + [FindMatch(item: 12, count: 4)])
    #expect(find.summary == "2 of 7")
    #expect(find.matches?.place == ConversationFind.Place(item: 4, index: 1))
    // Its item has fewer now: the last of them.
    looks = find.again()
    #expect(looks)
    find.answered([FindMatch(item: 4, count: 1), FindMatch(item: 12, count: 4)])
    #expect(find.matches?.place == ConversationFind.Place(item: 4, index: 0))
    // None up to there: the oldest.
    looks = find.again()
    #expect(looks)
    find.answered([FindMatch(item: 12, count: 4)])
    #expect(find.summary == "1 of 4")
}

/// A search's result is the current match, by its first; the others of the conversation are around it.
@Test func aResultIsTheCurrentMatch() {
    var find = ConversationFind()
    find.look(for: ["sign"])
    #expect(find.text.isEmpty && find.sought == .words(["sign"]))
    find.answered(three, at: 4)
    #expect(find.summary == "1 of 3")
    #expect(summaries(&find, stepping: [true, true, false]) == ["2 of 3", "3 of 3", "2 of 3"])
    // One the count doesn't have is there all the same.
    find.look(for: ["sign"])
    find.answered(three, at: 6)
    #expect(find.summary == "3 of 4")
    #expect(find.matches?.place == ConversationFind.Place(item: 6, index: 0))
}

@Test func anotherTextStartsOver() {
    var find = found(three)
    _ = find.step(forward: false)
    let looks = find.type("signi")
    #expect(looks)
    #expect(find.summary == nil)
    let stepped = find.step(forward: true)
    #expect(!stepped, "nothing to step through yet")
    find.answered(three)
    #expect(find.summary == "3 of 3")
}

@Test func nothingToFindAndNothingFound() {
    var find = ConversationFind()
    var looks = find.type("  ")
    #expect(!looks)
    #expect(find.phase == .empty)
    looks = find.again()
    #expect(!looks)
    find.answered(three)
    #expect(find.phase == .empty, "an answer nothing waits for")
    find = found([])
    #expect(find.summary == "No matches")
    let stepped = find.step(forward: true)
    #expect(!stepped)
    looks = find.again()
    #expect(looks)
    find.failed("the host isn't connected")
    #expect(find.summary == "the host isn't connected")
    looks = find.again()
    #expect(looks, "tried again when messages arrive")
}
