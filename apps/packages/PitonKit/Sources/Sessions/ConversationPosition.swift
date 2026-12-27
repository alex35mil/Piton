import CoreGraphics

/// Where the conversation list is, and who moves it: it follows its end, the user's scroll moves it, or the user
/// left it reading at a place. The list owns its rows' heights, so its end is real and its place is an entry and an
/// offset into it (`ReadingSpot`): nothing here corrects an estimate. The list reports what the user did and where it
/// landed; this says what the list should do (`Action`) and what the session keeps (`saving`).
///
/// - `following`: the list stays at its end as rows change, grow, or arrive, and as the prompt box resizes.
/// - `scrolling`: the user's scroll (a wheel, a trackpad, a drag, the scroll bar, its momentum) is moving it: nothing else
///   does. `atEnd`: where the scroll last was.
/// - `gliding`: a keyboard step is moving it smoothly. Any event that leaves this mode ends the glide. `toEnd`: it goes to
///   the list's end, wherever that is by then.
/// - `reading`: the user left it away from its end, at `place`. Rows changing above the place move nothing that shows.
/// - `opening`: a session left reading at a spot whose item isn't loaded yet: earlier pages load, one at a time, while
///   the list shows its end. Found, it goes to the spot; not found, it follows.
///
/// Only the user's scroll, the keyboard's moves, the ↓ button, and a send change the mode; the list's own measuring never
/// does. The keyboard's moves, the ↓ button, and a send stop the user's scroll in progress (`ConversationListController`),
/// so its end, if it still comes, changes nothing.
public struct ConversationPosition: Sendable, Equatable {
    public enum Mode: Sendable, Equatable {
        case following
        case scrolling(atEnd: Bool)
        case gliding(toEnd: Bool)
        case reading(place: ReadingSpot)
        case opening(searching: SpotSearch)
    }

    /// The search for a saved spot's item in earlier pages.
    public struct SpotSearch: Sendable, Equatable {
        public let saved: SavedSpot
        /// Pages loaded toward it so far.
        public let pages: Int
        /// A page is on its way.
        public let loading: Bool

        /// The most pages it loads looking for the spot: 500 entries.
        static let maxPages = 10
    }

    /// Older history above what's loaded.
    public enum History: Sendable, Equatable {
        /// Everything is loaded.
        case none
        case available
        case loading
        /// The last load failed: the next waits for the user's next scroll, so a dropped connection doesn't ask again on
        /// every move.
        case failed
    }

    /// How a list starts for a session.
    public enum Start: Sendable, Equatable {
        /// At its end, following: opened for the first time, or kept following.
        case end
        /// At a place the list kept for this session (a return to a kept session left reading).
        case place(ReadingSpot)
        /// At a spot the session was left reading at, found in its model or not (`SessionModel.locate`).
        case spot(SavedSpot, SpotLookup)
    }

    /// What the list should do.
    public enum Action: Sendable, Equatable {
        /// To its end.
        case toEnd
        /// An entry's top, plus the offset, to the visible top.
        case toPlace(ReadingSpot)
        /// By `points`, up when negative, as far as it scrolls: smoothly, on top of what's left of a step under way.
        case by(points: CGFloat)
        /// Ask for the page of older items before the first one.
        case loadEarlier
    }

    /// What the list keeps in place as its rows change: its end, or the visible top's entry and offset.
    public enum Keep: Sendable, Equatable {
        case end
        case top
    }

    public enum Event: Sendable, Equatable {
        /// The ↓ button, or a sent message.
        case follow
        /// The user's scroll is under way.
        case userScrolling
        /// The user's scroll came to rest: at the end, or at `place`. Taken only while it's what moves the list.
        case userIdle(atEnd: Bool, place: ReadingSpot?)
        /// The list started gliding for a `by`, or its glide got a new distance.
        case gliding(toEnd: Bool)
        /// A move the list made for an action (`by`, `toPlace`) landed: at the end, or at `place`.
        case landed(atEnd: Bool, place: ReadingSpot?)
        /// A move from the keyboard.
        case move(ConversationMove)
        /// The visible top came within a screen of the content's top.
        case nearTop
        /// Whether there's older history to load (the model's `hasMore`).
        case hasEarlier(Bool)
        /// The page asked for came, or didn't.
        case loadedEarlier(EarlierLoad)
        /// Where the spot being looked for is in the model, after a page.
        case located(SpotLookup)

        /// The event's name, for a log line.
        public var name: String {
            switch self {
            case .follow: "follow"
            case .userScrolling: "user_scrolling"
            case .userIdle: "user_idle"
            case .gliding: "gliding"
            case .landed: "landed"
            case .move: "move"
            case .nearTop: "near_top"
            case .hasEarlier: "has_earlier"
            case .loadedEarlier: "loaded_earlier"
            case .located: "located"
            }
        }
    }

    public private(set) var mode: Mode
    public private(set) var history: History = .none

    /// The position for `start`, and what the list does first.
    public static func starting(_ start: Start) -> (ConversationPosition, Action) {
        switch start {
        case .end:
            return (ConversationPosition(mode: .following), .toEnd)
        case .place(let place):
            return (ConversationPosition(mode: .reading(place: place)), .toPlace(place))
        case .spot(let saved, .found(let entry)):
            let place = ReadingSpot(entry: entry, offset: saved.spot.offset)
            return (ConversationPosition(mode: .reading(place: place)), .toPlace(place))
        case .spot(let saved, .older):
            // The page's availability comes with `hasEarlier`; the search starts then.
            return (
                ConversationPosition(mode: .opening(searching: SpotSearch(saved: saved, pages: 0, loading: false))),
                .toEnd
            )
        case .spot(_, .missing):
            return (ConversationPosition(mode: .following), .toEnd)
        }
    }

    private init(mode: Mode) {
        self.mode = mode
    }

    /// The ↓ button shows while the user reads away from the end, or scrolls away from it.
    public var offersBottom: Bool {
        switch mode {
        case .following, .opening: false
        case .scrolling(let atEnd): !atEnd
        case .gliding(let toEnd): !toEnd
        case .reading: true
        }
    }

    public var keeps: Keep {
        switch mode {
        case .following, .opening: .end
        case .scrolling, .gliding, .reading: .top
        }
    }

    /// What the session keeps as its reading spot: nothing to change, none (following), or the place.
    public enum Saving: Sendable, Equatable {
        case unchanged
        case following
        case reading(ReadingSpot)
    }

    public var saving: Saving {
        switch mode {
        case .following: .following
        case .reading(let place): .reading(place)
        case .scrolling, .gliding, .opening: .unchanged
        }
    }

    /// The saved spot being looked for: the list reports where its item is after each page (`located`).
    public var searching: SavedSpot? {
        switch mode {
        case .opening(let search): search.saved
        case .following, .scrolling, .gliding, .reading: nil
        }
    }

    /// Takes `event`, and says what the list should do, if anything.
    public mutating func handle(_ event: Event) -> Action? {
        switch event {
        case .follow:
            mode = .following
            return .toEnd
        case .userScrolling:
            // The user's scroll takes over, a search for a spot included.
            mode = .scrolling(atEnd: atEnd)
            switch history {
            case .failed: history = .available
            case .none, .available, .loading: break
            }
            return nil
        case .userIdle(let end, let place):
            switch mode {
            case .scrolling:
                mode = Self.rest(atEnd: end, place: place)
            // The scroll no longer moves the list (↓, a send, or a move stopped it): its end changes nothing.
            case .following, .gliding, .reading, .opening:
                break
            }
            return nil
        case .gliding(let toEnd):
            switch mode {
            case .following, .scrolling, .gliding, .reading: mode = .gliding(toEnd: toEnd)
            // A search moves nothing until it's done.
            case .opening: break
            }
            return nil
        case .landed(let end, let place):
            switch mode {
            // A move the list made for the user stopped their scroll first: where it landed decides.
            case .following, .reading, .scrolling, .gliding:
                mode = Self.rest(atEnd: end, place: place)
            case .opening:
                break
            }
            return nil
        case .move(let move):
            return moved(move)
        case .nearTop:
            return loadIfAvailable()
        case .hasEarlier(let more):
            switch history {
            case .loading: return nil
            case .none, .available, .failed: history = more ? .available : .none
            }
            switch mode {
            // A search waiting for history starts once it's known.
            case .opening(let search) where !search.loading: return located(.older)
            case .opening, .following, .scrolling, .gliding, .reading: return nil
            }
        case .loadedEarlier(let load):
            switch load {
            case .loaded(let more): history = more ? .available : .none
            case .failed: history = .failed
            }
            switch mode {
            case .opening(let search):
                switch load {
                case .loaded:
                    mode = .opening(searching: SpotSearch(saved: search.saved, pages: search.pages, loading: false))
                    return nil
                case .failed:
                    mode = .following
                    return .toEnd
                }
            case .following, .scrolling, .gliding, .reading:
                return nil
            }
        case .located(let lookup):
            return located(lookup)
        }
    }

    private var atEnd: Bool {
        switch mode {
        case .following, .opening: true
        case .scrolling(let atEnd): atEnd
        case .gliding(let toEnd): toEnd
        case .reading: false
        }
    }

    /// Where a scroll or a move came to rest: following at the end, else reading at its place. A rest with no place (an
    /// empty list) follows.
    private static func rest(atEnd: Bool, place: ReadingSpot?) -> Mode {
        guard !atEnd, let place else { return .following }
        return .reading(place: place)
    }

    private mutating func moved(_ move: ConversationMove) -> Action? {
        switch mode {
        // A search moves nothing until it's done, unless a place is asked for: it takes over.
        case .opening:
            switch move {
            case .place: break
            case .by, .reveal, .bottom: return nil
            }
        case .following, .scrolling, .gliding, .reading: break
        }
        switch move {
        case .bottom:
            mode = .following
            return .toEnd
        case .by(let points):
            return .by(points: points)
        case .reveal(let entry):
            return .toPlace(ReadingSpot(entry: entry, offset: 0))
        case .place(let spot):
            mode = .reading(place: spot)
            return .toPlace(spot)
        }
    }

    private mutating func located(_ lookup: SpotLookup) -> Action? {
        guard case .opening(let search) = mode, !search.loading else { return nil }
        switch lookup {
        case .found(let entry):
            let place = ReadingSpot(entry: entry, offset: search.saved.spot.offset)
            mode = .reading(place: place)
            return .toPlace(place)
        case .older:
            switch history {
            case .available where search.pages < SpotSearch.maxPages:
                history = .loading
                mode = .opening(searching: SpotSearch(saved: search.saved, pages: search.pages + 1, loading: true))
                return .loadEarlier
            case .available, .none, .loading, .failed:
                mode = .following
                return .toEnd
            }
        case .missing:
            mode = .following
            return .toEnd
        }
    }

    private mutating func loadIfAvailable() -> Action? {
        switch mode {
        // A search loads its own pages.
        case .opening: return nil
        case .following, .scrolling, .gliding, .reading: break
        }
        switch history {
        case .available:
            history = .loading
            return .loadEarlier
        case .none, .loading, .failed:
            return nil
        }
    }
}

/// A move the user asks for from the keyboard (`AppAction`'s scrolling actions).
public enum ConversationMove: Sendable, Equatable {
    /// By `points`, up when negative.
    case by(points: CGFloat)
    /// An entry's top to the visible top, as far as the conversation scrolls.
    case reveal(ItemID)
    /// To a place in an entry (a search's match), as far as the conversation scrolls.
    case place(ReadingSpot)
    /// To the end, following again.
    case bottom
}

/// What loading a page of older history came to.
public enum EarlierLoad: Sendable, Equatable {
    /// The page came; `more`: there's older history still.
    case loaded(more: Bool)
    case failed
}
