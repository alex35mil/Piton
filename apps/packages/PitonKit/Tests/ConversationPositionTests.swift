import CoreGraphics
import Testing

@testable import PitonKit

private let place = ReadingSpot(entry: 40, offset: 12)
private let saved = SavedSpot(view: 1, spot: ReadingSpot(entry: 7, offset: 30))

/// A list that opened at its end.
private func following() -> ConversationPosition {
    ConversationPosition.starting(.end).0
}

/// A session opened for the first time, or kept following, starts at its end and follows.
@Test func startsAtTheEndFollowing() {
    let (position, action) = ConversationPosition.starting(.end)
    #expect(action == .toEnd)
    #expect(position.mode == .following)
    #expect(position.keeps == .end)
    #expect(!position.offersBottom)
    #expect(position.saving == .following)
}

/// A return to a session the list kept reading goes back to its place and reads there.
@Test func aKeptPlaceIsWhereItReturns() {
    let (position, action) = ConversationPosition.starting(.place(place))
    #expect(action == .toPlace(place))
    #expect(position.mode == .reading(place: place))
    #expect(position.keeps == .top)
    #expect(position.offersBottom)
}

/// A saved spot found in the model is its entry's place, with the spot's offset: the entry's id now, which a run's
/// grouping can change.
@Test func aFoundSpotIsItsEntrysPlace() {
    let (position, action) = ConversationPosition.starting(.spot(saved, .found(5)))
    let expected = ReadingSpot(entry: 5, offset: 30)
    #expect(action == .toPlace(expected))
    #expect(position.mode == .reading(place: expected))
}

/// A spot of another view, or gone, opens at the end.
@Test func aMissingSpotFollows() {
    let (position, action) = ConversationPosition.starting(.spot(saved, .missing))
    #expect(action == .toEnd)
    #expect(position.mode == .following)
}

/// A spot older than what's loaded shows the end while earlier pages load toward it, one at a time; found, it goes there.
@Test func anOlderSpotLoadsPagesWhileTheEndShows() {
    var (position, action) = ConversationPosition.starting(.spot(saved, .older))
    #expect(action == .toEnd, "shown at its end meanwhile, not hidden")
    #expect(position.searching == saved)
    #expect(position.handle(.hasEarlier(true)) == .loadEarlier)
    #expect(position.handle(.located(.older)) == nil, "one page at a time")
    #expect(position.handle(.loadedEarlier(.loaded(more: true))) == nil)
    #expect(position.handle(.located(.older)) == .loadEarlier)
    _ = position.handle(.loadedEarlier(.loaded(more: true)))
    #expect(position.handle(.located(.found(3))) == .toPlace(ReadingSpot(entry: 3, offset: 30)))
    #expect(position.mode == .reading(place: ReadingSpot(entry: 3, offset: 30)))
}

/// The search is bounded, and a failed page or no more history ends it at the end.
@Test func aSearchEndsAtTheEnd() {
    var far = ConversationPosition.starting(.spot(saved, .older)).0
    _ = far.handle(.hasEarlier(true))
    for _ in 1..<ConversationPosition.SpotSearch.maxPages {
        _ = far.handle(.loadedEarlier(.loaded(more: true)))
        #expect(far.handle(.located(.older)) == .loadEarlier)
    }
    _ = far.handle(.loadedEarlier(.loaded(more: true)))
    #expect(far.handle(.located(.older)) == .toEnd, "bounded")
    #expect(far.mode == .following)

    var failing = ConversationPosition.starting(.spot(saved, .older)).0
    _ = failing.handle(.hasEarlier(true))
    #expect(failing.handle(.loadedEarlier(.failed)) == .toEnd)
    #expect(failing.mode == .following)

    var none = ConversationPosition.starting(.spot(saved, .older)).0
    #expect(none.handle(.hasEarlier(false)) == .toEnd, "nothing older to load")
}

/// The user's scroll takes over, a search included; where it comes to rest decides: the end follows, elsewhere reads.
@Test func theUsersScrollDecides() {
    var position = following()
    _ = position.handle(.userScrolling)
    #expect(position.mode == .scrolling(atEnd: true))
    #expect(!position.offersBottom)
    _ = position.handle(.userIdle(atEnd: false, place: place))
    #expect(position.mode == .reading(place: place))
    #expect(position.saving == .reading(place))
    _ = position.handle(.userScrolling)
    #expect(position.mode == .scrolling(atEnd: false))
    #expect(position.offersBottom, "the ↓ button while scrolled away")
    _ = position.handle(.userIdle(atEnd: true, place: place))
    #expect(position.mode == .following)

    var searching = ConversationPosition.starting(.spot(saved, .older)).0
    _ = searching.handle(.userScrolling)
    #expect(searching.searching == nil)
}

/// The ↓ button and a sent message follow again, from anywhere.
@Test func followGoesToTheEnd() {
    var position = ConversationPosition.starting(.place(place)).0
    #expect(position.handle(.follow) == .toEnd)
    #expect(position.mode == .following)
}

/// The keyboard: a step is a move whose landing decides the mode; the bottom follows; a response goes to its top.
@Test func keyboardMoves() {
    var position = following()
    #expect(position.handle(.move(.by(points: -300))) == .by(points: -300))
    _ = position.handle(.landed(atEnd: false, place: place))
    #expect(position.mode == .reading(place: place))
    #expect(position.handle(.move(.by(points: 300))) == .by(points: 300))
    _ = position.handle(.landed(atEnd: true, place: place))
    #expect(position.mode == .following, "a step down to the end follows")
    #expect(position.handle(.move(.reveal(9))) == .toPlace(ReadingSpot(entry: 9, offset: 0)))
    #expect(position.handle(.move(.bottom)) == .toEnd)
    #expect(position.mode == .following)
}

/// A move during the user's scroll stopped it (the list does): where the move landed decides.
@Test func aMoveDuringTheUsersScrollLands() {
    var position = following()
    _ = position.handle(.userScrolling)
    _ = position.handle(.landed(atEnd: false, place: place))
    #expect(position.mode == .reading(place: place))
}

/// A scroll's end that comes after ↓, a send, or a move stopped it changes nothing: the button stays away.
@Test func aStoppedScrollsEndChangesNothing() {
    var position = following()
    _ = position.handle(.userScrolling)
    _ = position.handle(.follow)
    _ = position.handle(.userIdle(atEnd: false, place: place))
    #expect(position.mode == .following)
    #expect(!position.offersBottom)

    _ = position.handle(.userScrolling)
    _ = position.handle(.landed(atEnd: false, place: place))
    _ = position.handle(.userIdle(atEnd: true, place: place))
    #expect(position.mode == .reading(place: place))
}

/// A keyboard step glides: the visible top is kept, not the end, the button shows on the way up, and the spot is saved
/// at rest.
@Test func aStepGlides() {
    var position = following()
    #expect(position.handle(.gliding(toEnd: false)) == nil)
    #expect(position.mode == .gliding(toEnd: false))
    #expect(position.keeps == .top)
    #expect(position.offersBottom)
    #expect(position.saving == .unchanged)
    _ = position.handle(.hasEarlier(true))
    #expect(position.handle(.nearTop) == .loadEarlier)
    _ = position.handle(.loadedEarlier(.loaded(more: true)))
    #expect(position.mode == .gliding(toEnd: false), "older history doesn't end it")
    _ = position.handle(.gliding(toEnd: true))
    #expect(!position.offersBottom)
    _ = position.handle(.landed(atEnd: true, place: place))
    #expect(position.mode == .following)
}

/// Whatever else moves the list takes over from a glide.
@Test func othersTakeOverAGlide() {
    var gliding = following()
    _ = gliding.handle(.gliding(toEnd: false))
    var position = gliding
    _ = position.handle(.userScrolling)
    #expect(position.mode == .scrolling(atEnd: false))
    position = gliding
    #expect(position.handle(.follow) == .toEnd)
    #expect(position.mode == .following)
    position = gliding
    #expect(position.handle(.move(.bottom)) == .toEnd)
    #expect(position.mode == .following)
    position = gliding
    _ = position.handle(.landed(atEnd: false, place: place))
    #expect(position.mode == .reading(place: place))
}

/// Older history loads near the top, once at a time; a failed load waits for the user's next scroll.
@Test func olderHistory() {
    var position = following()
    #expect(position.handle(.nearTop) == nil, "nothing known to load")
    _ = position.handle(.hasEarlier(true))
    #expect(position.handle(.nearTop) == .loadEarlier)
    #expect(position.handle(.nearTop) == nil, "one at a time")
    _ = position.handle(.loadedEarlier(.failed))
    #expect(position.handle(.nearTop) == nil, "waits for the user's scroll")
    _ = position.handle(.userScrolling)
    #expect(position.handle(.nearTop) == .loadEarlier)
    _ = position.handle(.loadedEarlier(.loaded(more: false)))
    #expect(position.handle(.nearTop) == nil, "everything loaded")
}

/// While following, the list keeps its end through any change; reading, its visible top.
@Test func whatTheListKeeps() {
    var position = following()
    #expect(position.keeps == .end)
    _ = position.handle(.userScrolling)
    #expect(position.keeps == .top, "the user's scroll isn't pulled back to the end")
    _ = position.handle(.userIdle(atEnd: false, place: place))
    #expect(position.keeps == .top)
}
