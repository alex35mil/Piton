import Foundation

@testable import PitonKit

/// Points as a step writes them: `12`, `12.5`.
private func written(_ points: Double) -> String {
    Int(exactly: points).map(String.init) ?? String(points)
}

/// One thing done to a drawn screen (`--do`), written as its `description` is.
enum Step: Equatable, Sendable, CustomStringConvertible {
    enum Click: String, CaseIterable, Sendable {
        case single = "click"
        case double = "double-click"
        case right = "right-click"
    }

    /// Where the pointer goes.
    enum Target: Equatable, Sendable, CustomStringConvertible {
        /// Points from the window's top-left corner.
        case point(CGPoint)
        /// The middle of the element with this label.
        case element(String)

        var description: String {
            switch self {
            case .point(let point): "\(written(point.x)),\(written(point.y))"
            case .element(let label): label
            }
        }
    }

    case click(Click, Target)
    case hover(Target)
    /// Positive points scroll toward the end; without a target, in the middle of the screen.
    case scroll(Double, Target?)
    case key(KeySequence)
    case type(String)
    case wait(Duration)
    /// The user makes the window this large.
    case resize(CGSize)
    /// The user drags the sidebar's edge until it's this wide.
    case sidebar(Double)
    /// Saves the picture as it is, with this name after the screen's.
    case shot(String)

    var description: String {
        switch self {
        case .click(let click, let target): "\(click.rawValue) \(target)"
        case .hover(let target): "hover \(target)"
        case .scroll(let points, let target):
            "scroll \(written(points))\(target.map { " on \($0)" } ?? "")"
        case .key(let sequence): "key \(sequence)"
        case .type(let text): "type \(text)"
        case .wait(let time): "wait \(Int(time / .milliseconds(1)))"
        case .resize(let size): "resize \(written(size.width))x\(written(size.height))"
        case .sidebar(let width): "sidebar \(written(width))"
        case .shot(let name): "shot \(name)"
        }
    }

    /// Why a step's text isn't one.
    enum Problem: Error, Equatable, CustomStringConvertible {
        case unknown(String)
        case missing(step: String, what: String)
        case key(String, ChordError)

        var description: String {
            switch self {
            case .unknown(let name):
                "no step \(name.debugDescription): use click, double-click, right-click, hover, scroll, key, type, wait, resize, sidebar, or shot"
            case .missing(let step, let what): "\(step) needs \(what)"
            case .key(let text, let error): "\(text.debugDescription) isn't a key: \(error)"
            }
        }
    }

    init(parsing text: String) throws(Problem) {
        let parts = text.split(separator: " ", maxSplits: 1, omittingEmptySubsequences: false)
        let name = String(parts[0])
        let rest = parts.count > 1 ? String(parts[1]) : ""
        if let click = Click(rawValue: name) {
            self = .click(click, try Self.target(rest, for: name))
            return
        }
        switch name {
        case "hover": self = .hover(try Self.target(rest, for: name))
        case "scroll":
            let on = rest.split(separator: " on ", maxSplits: 1).map(String.init)
            guard let first = on.first, let points = Double(first), points.isFinite else {
                throw .missing(step: name, what: "points, as in `scroll 200` or `scroll 200 on 400,300`")
            }
            self = .scroll(points, on.count > 1 ? try Self.target(on[1], for: name) : nil)
        case "key":
            do throws(ChordError) {
                self = .key(try KeySequence(parsing: rest))
            } catch {
                throw .key(rest, error)
            }
        case "type":
            guard !rest.isEmpty else { throw .missing(step: name, what: "text") }
            self = .type(rest)
        case "wait":
            guard let milliseconds = Int(rest), milliseconds > 0 else {
                throw .missing(step: name, what: "milliseconds, as in `wait 300`")
            }
            self = .wait(.milliseconds(milliseconds))
        case "resize":
            let sides = rest.split(separator: "x", omittingEmptySubsequences: false).map { Double($0) }
            guard sides.count == 2, let width = sides[0], let height = sides[1], width >= 1, height >= 1,
                width.isFinite, height.isFinite
            else { throw .missing(step: name, what: "a size, as in `resize 900x700`") }
            self = .resize(CGSize(width: width, height: height))
        case "sidebar":
            guard let width = Double(rest), width >= 1, width.isFinite else {
                throw .missing(step: name, what: "a width, as in `sidebar 420`")
            }
            self = .sidebar(width)
        case "shot":
            guard !rest.isEmpty, !rest.contains("/") else { throw .missing(step: name, what: "a name, without `/`") }
            self = .shot(rest)
        default: throw .unknown(name)
        }
    }

    private static func target(_ text: String, for step: String) throws(Problem) -> Target {
        guard !text.isEmpty else { throw .missing(step: step, what: "`x,y` or an element's label") }
        let numbers = text.split(separator: ",", omittingEmptySubsequences: false).map { Double($0) }
        if numbers.count == 2, let x = numbers[0], let y = numbers[1] { return .point(CGPoint(x: x, y: y)) }
        return .element(text)
    }
}
