import CoreGraphics

/// A place in the conversation, kept across layouts: an entry, and how far into it the visible top is. Content y alone
/// doesn't survive rows changing height above it, nor items going in above; an entry's id survives both.
public struct ReadingSpot: Sendable, Hashable {
    /// The entry at the visible top (`ConversationEntry.id`).
    public let entry: ItemID
    /// How far below the entry's top the visible top is; negative in the gap above it.
    public let offset: CGFloat

    public init(entry: ItemID, offset: CGFloat) {
        self.entry = entry
        self.offset = offset
    }
}

/// The spot a session was left reading at, kept by the store across the conversation going away: with the view its items
/// are of, since item ids mean something only in one view (a pi that started again numbers them anew).
public struct SavedSpot: Sendable, Hashable {
    public let view: ViewID
    public let spot: ReadingSpot

    public init(view: ViewID, spot: ReadingSpot) {
        self.view = view
        self.spot = spot
    }
}

/// Where a saved spot's item is in a session's model (`SessionModel.locate`).
public enum SpotLookup: Sendable, Equatable {
    /// Loaded, in this entry (its id now: a run's can change when its items are grouped anew).
    case found(ItemID)
    /// Older than what's loaded: an earlier page may have it.
    case older
    /// Not to be found: of another view, or gone from it.
    case missing
}
