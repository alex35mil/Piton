import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// What a text view marks in its text: the matches of a search, the current one stronger. Drawn over the text, so marking
/// changes no layout.
struct MatchMarks: Equatable {
    let matcher: TextMatcher
    /// Which of the text's matches is the current one; past the last, the last.
    var current: Int?
    let color: PlatformColor
}

/// One match in a laid-out text: in its characters, or in a block embedded in it (a code block, a wide table), whose own
/// text view marks it.
enum TextMatch {
    case text(NSRange)
    /// In the block at `location`: which of the block's matches, and how far down the block's text its line is (0 to 1).
    case embedded(EmbeddedBlock, location: Int, index: Int, share: CGFloat)

    /// The matches in `text`, in reading order.
    static func all(_ matcher: TextMatcher, in text: NSAttributedString) -> [TextMatch] {
        var found = ranges(matcher, in: text).map { (at: $0.location, match: TextMatch.text($0)) }
        text.enumerateAttribute(.pitonEmbedded, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            guard let block = value as? EmbeddedBlock, let inside = block.text else { return }
            let lines = CGFloat(inside.split(separator: "\n", omittingEmptySubsequences: false).count)
            for (index, match) in matcher.ranges(in: inside).enumerated() {
                let above =
                    (inside as NSString).substring(to: match.location).split(
                        separator: "\n", omittingEmptySubsequences: false
                    ).count - 1
                found.append(
                    (
                        range.location,
                        .embedded(block, location: range.location, index: index, share: CGFloat(above) / lines)
                    ))
            }
        }
        // Stable: a block's matches keep their order at its one character.
        return found.enumerated()
            .sorted { ($0.element.at, $0.offset) < ($1.element.at, $1.offset) }
            .map(\.element.match)
    }

    /// The matches in `text`'s characters, passing over those that are only drawn (`pitonSymbol`), which the core's count of
    /// the matches doesn't have.
    private static func ranges(_ matcher: TextMatcher, in text: NSAttributedString) -> [NSRange] {
        var symbols: [Int] = []
        text.enumerateAttribute(.pitonSymbol, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            if value != nil { symbols += range.location..<NSMaxRange(range) }
        }
        guard !symbols.isEmpty else { return matcher.ranges(in: text.string) }
        let words = NSMutableString(string: text.string)
        for symbol in symbols.reversed() { words.deleteCharacters(in: NSRange(location: symbol, length: 1)) }
        /// Where `index` of the words is in the text.
        func place(_ index: Int) -> Int { symbols.reduce(index) { $1 <= $0 ? $0 + 1 : $0 } }
        return matcher.ranges(in: words as String).filter { $0.length > 0 }.map { range in
            let start = place(range.location)
            return NSRange(location: start, length: place(NSMaxRange(range) - 1) + 1 - start)
        }
    }

    /// Where it starts from the top of the text `manager` lays out.
    @MainActor
    func top(in manager: NSTextLayoutManager) -> CGFloat? {
        switch self {
        case .text(let range):
            return Self.rects(of: range, in: manager).first?.minY
        case .embedded(let block, let location, _, let share):
            guard let characters = Self.range(NSRange(location: location, length: 1), in: manager) else { return nil }
            manager.ensureLayout(for: characters)
            guard let fragment = manager.textLayoutFragment(for: characters.location),
                let line = fragment.textLineFragments.first?.typographicBounds
            else { return nil }
            // In a folded block, a match past what shows is at its end.
            return fragment.layoutFragmentFrame.minY + line.maxY - block.size.height
                + min(block.unfolded * share, block.size.height)
        }
    }

    /// The rectangles `range`'s characters take, one for each line.
    @MainActor
    static func rects(of range: NSRange, in manager: NSTextLayoutManager) -> [CGRect] {
        guard let characters = self.range(range, in: manager) else { return [] }
        manager.ensureLayout(for: characters)
        var rects: [CGRect] = []
        manager.enumerateTextSegments(in: characters, type: .standard, options: []) { _, frame, _, _ in
            if frame.width > 0 { rects.append(frame) }
            return true
        }
        return rects
    }

    private static func range(_ range: NSRange, in manager: NSTextLayoutManager) -> NSTextRange? {
        guard let content = manager.textContentManager,
            let start = content.location(content.documentRange.location, offsetBy: range.location),
            let end = content.location(start, offsetBy: range.length)
        else { return nil }
        return NSTextRange(location: start, end: end)
    }
}

/// The marks over a text view's text: a rounded shape on each match. Clicks go through to the text.
final class MatchMarksView: PlatformView {
    private let matches = CAShapeLayer()
    private let current = CAShapeLayer()

    init() {
        super.init(frame: .zero)
        #if os(macOS)
            wantsLayer = true
            let layer = self.layer
        #else
            isUserInteractionEnabled = false
            let layer: CALayer? = self.layer
        #endif
        layer?.addSublayer(matches)
        layer?.addSublayer(current)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a coder") }

    func show(_ rects: [CGRect], current currentRects: [CGRect], color: PlatformColor) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        matches.path = Self.path(rects)
        matches.fillColor = color.withAlphaComponent(0.25).cgColor
        current.path = Self.path(currentRects)
        current.fillColor = color.withAlphaComponent(0.45).cgColor
        current.strokeColor = color.cgColor
        current.lineWidth = 1
        CATransaction.commit()
    }

    /// The current match's shape, for a test.
    var currentPath: CGPath? { current.path }

    private static func path(_ rects: [CGRect]) -> CGPath {
        let path = CGMutablePath()
        for rect in rects {
            let corner = min(3, rect.width / 2, rect.height / 2)
            path.addRoundedRect(in: rect, cornerWidth: corner, cornerHeight: corner)
        }
        return path
    }

    #if os(macOS)
        override var isFlipped: Bool { true }
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    #endif
}
