import CoreGraphics
import Testing

@testable import PitonKit

private func rect(_ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ height: CGFloat) -> CGRect {
    CGRect(x: x, y: y, width: width, height: height)
}

/// Every move there is on `map`.
private func moves(_ map: FocusMap, from area: FocusArea) -> [FocusDirection: FocusArea] {
    Dictionary(
        uniqueKeysWithValues: FocusDirection.allCases.compactMap { direction in
            map.nearest(from: area, toward: direction).map { (direction, $0) }
        })
}

/// Where the areas of a window are: the session list, the conversation with its prompt box, and the widgets, or the Review
/// Panel's page and comments.
struct FocusAreaTests {
    private let below = FocusMap([
        .sidebar: rect(0, 52, 300, 748), .prompt: rect(300, 52, 400, 748),
        .mockup: rect(700, 90, 600, 500), .comments: rect(700, 590, 600, 210),
    ])

    @Test func theFocusGoesToWhatsThere() {
        #expect(moves(below, from: .sidebar) == [.right: .prompt])
        #expect(moves(below, from: .prompt) == [.left: .sidebar, .right: .mockup])
        #expect(moves(below, from: .mockup) == [.left: .prompt, .down: .comments])
        #expect(moves(below, from: .comments) == [.left: .prompt, .up: .mockup])
        let widgets = FocusMap([
            .sidebar: rect(0, 52, 300, 748), .prompt: rect(400, 52, 860, 748), .widgets: rect(1260, 52, 320, 748),
        ])
        #expect(moves(widgets, from: .prompt) == [.left: .sidebar, .right: .widgets])
        #expect(moves(widgets, from: .widgets) == [.left: .prompt])
    }

    @Test func commentsBesideThePageAreOnItsRight() {
        var map = below
        map.places[.mockup] = rect(700, 90, 700, 710)
        map.places[.comments] = rect(1400, 90, 340, 710)
        #expect(moves(map, from: .prompt)[.right] == .mockup)
        #expect(moves(map, from: .mockup) == [.left: .prompt, .right: .comments])
        #expect(moves(map, from: .comments) == [.left: .mockup])
    }

    @Test func withNothingThatWayThereIsNone() {
        let map = FocusMap([.mockup: rect(0, 0, 400, 500), .comments: rect(0, 500, 400, 100)])
        #expect(moves(map, from: .mockup) == [.down: .comments])
        #expect(moves(map, from: .comments) == [.up: .mockup])
        #expect(moves(map, from: .prompt).isEmpty, "it isn't on screen")
        // Past its corner isn't beside it; one with no room isn't there.
        let corner = FocusMap([.prompt: rect(0, 500, 400, 100), .mockup: rect(400, 0, 400, 500)])
        #expect(moves(corner, from: .prompt).isEmpty)
        let squeezed = FocusMap([.prompt: rect(0, 0, 400, 600), .widgets: rect(0, 0, 400, 0)])
        #expect(moves(squeezed, from: .prompt).isEmpty)
    }

    @Test func bothKeysMoveItFromAnywhereInTheWindow() throws {
        let keymap = Keymap(file: [], device: .mac)
        let names: [(FocusDirection, String)] = [(.left, "left"), (.right, "right"), (.up, "up"), (.down, "down")]
        for path in [KeymapContext.prompt.path, KeymapContext.focusedReviewPanel.path, [.app, .floatingPanel]] {
            for (direction, key) in names {
                for modifiers in ["control+shift", "control+shift+command"] {
                    let sequence = try KeySequence(parsing: "\(modifiers)+\(key)")
                    #expect(keymap.resolve(sequence, on: path) == .action(.focus(direction)), "\(sequence)")
                }
            }
        }
        #expect(keymap.menuChord(for: .focus(.left), on: [.app]) == KeyChord(.left, [.control, .shift]))
        // The Inspector's scrolling keeps its own.
        #expect(
            keymap.resolve(try KeySequence(parsing: "control+up"), on: KeymapContext.explorer.path)
                == .action(.scrollFileUp))
    }

    /// A key the user gave something else in a conversation is theirs there, and still moves the focus elsewhere.
    @Test func theUsersOwnKeyWins() throws {
        let keymap = Keymap(
            file: [
                KeymapBlockWire(
                    context: ["conversation"], device: nil,
                    bindings: [("control+shift+up", .action("conversation.scroll_line_up"))])
            ], device: .mac)
        let up = try KeySequence(parsing: "control+shift+up")
        #expect(keymap.resolve(up, on: KeymapContext.prompt.path) == .action(.scrollLineUp))
        #expect(keymap.resolve(up, on: KeymapContext.focusedReviewPanel.path) == .action(.focus(.up)))
        let left = try KeySequence(parsing: "control+shift+left")
        #expect(keymap.resolve(left, on: KeymapContext.prompt.path) == .action(.focus(.left)))
    }
}
