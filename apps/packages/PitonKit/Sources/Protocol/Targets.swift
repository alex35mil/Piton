import Foundation

// What something points at in what the user or an agent looks at: a comment on a preview, an agent's action in an app.
// Mirrored from the daemon's `target.rs`: see `Protocol.swift`.

/// An element where the content knows its elements, otherwise a position.
public enum Target: Sendable, Hashable {
    case element(TargetElement)
    /// A point from the top left corner: of a page, in its CSS pixels; of a Simulator's screen, in points.
    case position(on: TargetSurface, x: Double, y: Double)

    /// It in a few words, for the user.
    public var title: String {
        switch self {
        case .element(let element):
            guard let words = element.name ?? element.text else {
                // A tag says little to a user: only when there's nothing else.
                return element.role
                    ?? {
                        switch element.on {
                        case .page(let tag, _): tag
                        case .simulator: "Element"
                        }
                    }()
            }
            let quoted = "\u{201c}\(words)\u{201d}"
            return element.role.map { "\($0) \(quoted)" } ?? quoted
        case .position(_, let x, let y): return "Point \(Int(x.rounded())), \(Int(y.rounded()))"
        }
    }
}

/// What a position is on.
public enum TargetSurface: String, Codable, Sendable, Hashable {
    case page, simulator
}

public struct TargetElement: Sendable, Hashable {
    /// What an element is on, with what only that kind has.
    public enum On: Sendable, Hashable {
        /// `tag`: its HTML tag, lowercase. `selector`: a CSS selector only it matched when it was pointed at.
        case page(tag: String, selector: String)
        case simulator
    }

    public let on: On
    /// Its ARIA role, given or its tag's own; in the Simulator, what iOS says it is.
    public let role: String?
    /// What assistive technology calls it.
    public let name: String?
    /// What it holds: a field's text, a switch's state.
    public let value: String?
    /// In the Simulator, its accessibility identifier.
    public let testID: String?
    /// The start of its text.
    public let text: String?
    public let bounds: TargetBounds

    public init(
        on: On, role: String? = nil, name: String? = nil, value: String? = nil, testID: String? = nil,
        text: String? = nil, bounds: TargetBounds
    ) {
        self.on = on
        self.role = role
        self.name = name
        self.value = value
        self.testID = testID
        self.text = text
        self.bounds = bounds
    }
}

/// Where an element was, as a position on the same is.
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
        case .position(let on, let x, let y):
            return .object([
                "kind": .string("position"), "on": .string(on.rawValue), "x": .number(x), "y": .number(y),
            ])
        case .element(let element):
            var fields: [String: JSON?] = [
                "kind": .string("element"), "role": element.role.map(JSON.string),
                "name": element.name.map(JSON.string),
                "value": element.value.map(JSON.string), "test_id": element.testID.map(JSON.string),
                "text": element.text.map(JSON.string),
                "bounds": .object([
                    "x": .number(element.bounds.x), "y": .number(element.bounds.y),
                    "width": .number(element.bounds.width), "height": .number(element.bounds.height),
                ]),
            ]
            switch element.on {
            case .page(let tag, let selector):
                fields["on"] = .string(TargetSurface.page.rawValue)
                fields["tag"] = .string(tag)
                fields["selector"] = .string(selector)
            case .simulator: fields["on"] = .string(TargetSurface.simulator.rawValue)
            }
            return .object(fields.compactMapValues { $0 })
        }
    }
}

extension Target: Codable {
    private enum CodingKeys: String, CodingKey { case kind, on, x, y }
    private enum Kind: String, Codable { case element, position }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(Kind.self, forKey: .kind) {
        case .element: self = .element(try TargetElement(from: decoder))
        case .position:
            self = .position(
                on: try c.decode(TargetSurface.self, forKey: .on), x: try c.decode(Double.self, forKey: .x),
                y: try c.decode(Double.self, forKey: .y))
        }
    }

    public func encode(to encoder: Encoder) throws { try json.encode(to: encoder) }
}

extension TargetElement: Decodable {
    private enum CodingKeys: String, CodingKey {
        case on, tag, selector, role, name, value, text, bounds
        case testID = "test_id"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let on: On =
            switch try c.decode(TargetSurface.self, forKey: .on) {
            case .page:
                .page(
                    tag: try c.decode(String.self, forKey: .tag), selector: try c.decode(String.self, forKey: .selector)
                )
            case .simulator: .simulator
            }
        self.init(
            on: on, role: try c.decodeIfPresent(String.self, forKey: .role),
            name: try c.decodeIfPresent(String.self, forKey: .name),
            value: try c.decodeIfPresent(String.self, forKey: .value),
            testID: try c.decodeIfPresent(String.self, forKey: .testID),
            text: try c.decodeIfPresent(String.self, forKey: .text),
            bounds: try c.decode(TargetBounds.self, forKey: .bounds))
    }
}
