import Foundation

/// The session list's filter on this device, kept for the next launch: the values chosen, never the text looked for.
public struct SessionFilterPreferences {
    let defaults: UserDefaults

    static let key = "session_list.filter"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The filter as it was left; none when there's nothing kept, or it can't be read.
    public var filter: SessionFilter {
        let kept = defaults.data(forKey: Self.key).flatMap {
            try? JSONDecoder().decode([SessionCriterion].self, from: $0)
        }
        return SessionFilter(kept ?? [])
    }

    public func keep(_ filter: SessionFilter) {
        if filter.criteria.isEmpty {
            defaults.removeObject(forKey: Self.key)
        } else if let data = try? JSONEncoder().encode(filter.criteria) {
            defaults.set(data, forKey: Self.key)
        }
    }
}
