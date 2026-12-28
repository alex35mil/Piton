import CoreGraphics

/// A part of a screen that can have the keyboard focus. The focus moves between them by where they are (`FocusMap`): a view
/// says it's one, and there's no list of which is beside which.
public enum FocusArea: CaseIterable, Sendable, Hashable {
    /// The session list.
    case sidebar
    /// The prompt box, with what's right over it (a question, the find bar, a flag's note) and the conversation it's for, whose
    /// keys work from there: all of the conversation's column, on a screen without a box too.
    case prompt
    /// The session's widgets.
    case widgets
    /// The Review Panel's page.
    case mockup
    /// The Review Panel's comments.
    case comments
}

/// Where the focus moves (`AppAction.focus`), named as after `app.focus_` in a binding.
public enum FocusDirection: String, CaseIterable, Sendable, Hashable {
    case left, right, up, down

    var title: String {
        switch self {
        case .left: "Focus Left"
        case .right: "Focus Right"
        case .up: "Focus Up"
        case .down: "Focus Down"
        }
    }
}

/// The areas on a screen and their places, y growing down.
public struct FocusMap: Sendable, Equatable {
    public var places: [FocusArea: CGRect]

    public init(_ places: [FocusArea: CGRect] = [:]) { self.places = places }

    /// Measured edges that meet are a hair apart.
    private static let slack: CGFloat = 1

    /// The nearest area from `area` toward `direction`: one that's past its edge there, and beside it across. Of two as
    /// near, the one with more of its side along `area`'s.
    public func nearest(from area: FocusArea, toward direction: FocusDirection) -> FocusArea? {
        guard let from = places[area] else { return nil }
        let beside = FocusArea.allCases.compactMap { other -> (area: FocusArea, gap: CGFloat, shared: CGFloat)? in
            guard other != area, let place = places[other], !place.isEmpty else { return nil }
            let gap: CGFloat
            let shared: CGFloat
            switch direction {
            case .left:
                gap = from.minX - place.maxX
                shared = Self.shared(from.minY...from.maxY, place.minY...place.maxY)
            case .right:
                gap = place.minX - from.maxX
                shared = Self.shared(from.minY...from.maxY, place.minY...place.maxY)
            case .up:
                gap = from.minY - place.maxY
                shared = Self.shared(from.minX...from.maxX, place.minX...place.maxX)
            case .down:
                gap = place.minY - from.maxY
                shared = Self.shared(from.minX...from.maxX, place.minX...place.maxX)
            }
            guard gap >= -Self.slack, shared > Self.slack else { return nil }
            return (other, gap, shared)
        }
        guard let least = beside.map(\.gap).min() else { return nil }
        return beside.filter { $0.gap <= least + 2 * Self.slack }.max { $0.shared < $1.shared }?.area
    }

    private static func shared(_ one: ClosedRange<CGFloat>, _ other: ClosedRange<CGFloat>) -> CGFloat {
        min(one.upperBound, other.upperBound) - max(one.lowerBound, other.lowerBound)
    }
}
