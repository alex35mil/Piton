import Foundation

/// The session list's filter on this device, kept for the next launch: the values chosen, never the text looked for, and
/// the host they were chosen on, since a project's number is its host's.
public struct SessionFilterPreferences {
    let defaults: UserDefaults

    static let key = "session_list.filter"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    private struct Kept: Codable {
        /// `DaemonState.hostID`; nil when it was chosen before the host said who it is.
        let host: String?
        let criteria: [SessionCriterion]
    }

    private var kept: Kept? {
        defaults.data(forKey: Self.key).flatMap { try? JSONDecoder().decode(Kept.self, from: $0) }
    }

    /// The filter as it was left; none when there's nothing kept, or it can't be read.
    public var filter: SessionFilter { SessionFilter(kept?.criteria ?? []) }
    /// The host it was chosen on.
    public var host: String? { kept?.host }

    public func keep(_ filter: SessionFilter, host: String?) {
        if filter.criteria.isEmpty {
            defaults.removeObject(forKey: Self.key)
        } else if let data = try? JSONEncoder().encode(Kept(host: host, criteria: filter.criteria)) {
            defaults.set(data, forKey: Self.key)
        }
    }
}
