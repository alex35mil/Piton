import Foundation

// What something points at in what the user or an agent looks at: a comment on a preview today.
// Mirrored from the daemon's `target.rs`: see `Protocol.swift`.

/// An element where the content knows its elements, otherwise a position.
public enum Target: Sendable, Hashable {
    case element(TargetElement)
    /// A point of the page, in its CSS pixels from its top left corner.
    case position(x: Double, y: Double)

    /// It in a few words, for the user.
    public var title: String {
        switch self {
        case .element(let element):
            // A tag says little to a user: only when there's nothing else.
            guard let words = element.name ?? element.text else { return element.role ?? element.tag }
            let quoted = "\u{201c}\(words)\u{201d}"
            return element.role.map { "\($0) \(quoted)" } ?? quoted
        case .position(let x, let y): return "Point \(Int(x.rounded())), \(Int(y.rounded()))"
        }
    }
}

public struct TargetElement: Codable, Sendable, Hashable {
    /// Its HTML tag, lowercase.
    public let tag: String
    /// Its ARIA role, given or its tag's own.
    public let role: String?
    /// What assistive technology calls it.
    public let name: String?
    public let testID: String?
    /// The start of its text.
    public let text: String?
    /// A CSS selector only it matched when it was pointed at.
    public let selector: String
    public let bounds: TargetBounds

    enum CodingKeys: String, CodingKey {
        case tag, role, name, text, selector, bounds
        case testID = "test_id"
    }

    public init(
        tag: String, role: String? = nil, name: String? = nil, testID: String? = nil, text: String? = nil,
        selector: String, bounds: TargetBounds
    ) {
        self.tag = tag
        self.role = role
        self.name = name
        self.testID = testID
        self.text = text
        self.selector = selector
        self.bounds = bounds
    }
}

/// Where an element was in the page, in its CSS pixels.
public struct TargetBounds: Codable, Sendable, Hashable {
    public let x: Double
    public let y: Double
    public let width: Double
    public let height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }
}

extension Target {
    /// It as a request carries it.
    var json: JSON {
        switch self {
        case .position(let x, let y): .object(["kind": .string("position"), "x": .number(x), "y": .number(y)])
        case .element(let element):
            .object(
                [
                    "kind": .string("element"), "tag": .string(element.tag), "selector": .string(element.selector),
                    "role": element.role.map(JSON.string), "name": element.name.map(JSON.string),
                    "test_id": element.testID.map(JSON.string), "text": element.text.map(JSON.string),
                    "bounds": .object([
                        "x": .number(element.bounds.x), "y": .number(element.bounds.y),
                        "width": .number(element.bounds.width), "height": .number(element.bounds.height),
                    ]),
                ].compactMapValues { $0 })
        }
    }
}

extension Target: Codable {
    private enum CodingKeys: String, CodingKey { case kind, x, y }
    private enum Kind: String, Codable { case element, position }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(Kind.self, forKey: .kind) {
        case .element: self = .element(try TargetElement(from: decoder))
        case .position:
            self = .position(x: try c.decode(Double.self, forKey: .x), y: try c.decode(Double.self, forKey: .y))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .element(let element):
            try c.encode(Kind.element, forKey: .kind)
            try element.encode(to: encoder)
        case .position(let x, let y):
            try c.encode(Kind.position, forKey: .kind)
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
        }
    }
}
