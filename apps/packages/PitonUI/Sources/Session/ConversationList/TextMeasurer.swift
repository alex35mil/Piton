import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A text's height without a view: a text source laid out by TextKit 2 at a width, as `TextKitView.measure` lays it out
/// (the same container, the same fragment delegate), so the height a part gets is the height its text view draws. Only
/// the pieces from the first one that changed are laid out again, as `TextState` does for a view.
@MainActor
final class TextMeasurer<Source: TextSource> {
    private let storage = NSTextContentStorage()
    private let text = NSTextStorage()
    private let manager = NSTextLayoutManager()
    private let container = NSTextContainer(size: CGSize(width: 1, height: CGFloat.greatestFiniteMagnitude))
    private var pieces: [(key: AnyHashable, length: Int)] = []
    private var style: Source.Style?
    private var width: CGFloat = -1
    private var measured: CGFloat?

    init() {
        container.lineFragmentPadding = 0
        manager.textContainer = container
        manager.delegate = DecoratingLayout.shared
        storage.textStorage = text
        storage.addTextLayoutManager(manager)
    }

    /// How far below the text's top its `index`th match of `matcher` starts, as last laid out; the last match past the
    /// last, nil without any.
    func top(of index: Int, _ matcher: TextMatcher) -> CGFloat? {
        match(index, matcher)?.top(in: manager)
    }

    /// The text's `index`th match of `matcher`; the last past the last, nil without any.
    func match(_ index: Int, _ matcher: TextMatcher) -> TextMatch? {
        let matches = TextMatch.all(matcher, in: text)
        return matches.isEmpty ? nil : matches[min(index, matches.count - 1)]
    }

    /// Where to cut the text, as last laid out, to show at most `height` of it: after the last whole line that fits, or at
    /// `height` when that leaves less than half of it (a tall block crosses it).
    func cut(at height: CGFloat) -> CGFloat {
        var end: CGFloat = 0
        manager.enumerateTextLayoutFragments(from: manager.documentRange.location, options: [.ensuresLayout]) {
            fragment in
            let top = fragment.layoutFragmentFrame.minY
            for line in fragment.textLineFragments {
                let bottom = top + line.typographicBounds.maxY
                guard bottom <= height else { return false }
                end = bottom
            }
            return true
        }
        return ceil(end < height / 2 ? height : end)
    }

    func height(_ source: Source, width given: CGFloat) -> CGFloat {
        if style != source.style {
            pieces = []
            style = source.style
            measured = nil
        }
        // Text wraps at its part's width (its view reaches `bleed` past it on each side); text that doesn't wrap keeps
        // its lines whatever the width.
        let width = source.wraps ? max(given, 1) : TextKitView.unbounded
        if width != self.width {
            self.width = width
            container.size = CGSize(width: width, height: CGFloat.greatestFiniteMagnitude)
            manager.invalidateLayout(for: manager.documentRange)
            measured = nil
        }
        let next = source.pieces(width: width)
        var same = 0
        var offset = 0
        while same < pieces.count, same < next.count, pieces[same].key == next[same].key {
            offset += pieces[same].length
            same += 1
        }
        if same < pieces.count || same < next.count {
            let tail = NSMutableAttributedString()
            var kept = Array(pieces[..<same])
            for piece in next[same...] {
                let made = piece.make()
                tail.append(made)
                kept.append((piece.key, made.length))
            }
            storage.performEditingTransaction {
                text.replaceCharacters(in: NSRange(location: offset, length: text.length - offset), with: tail)
            }
            pieces = kept
            measured = nil
        }
        if let measured { return measured }
        manager.ensureLayout(for: manager.documentRange)
        let height = ceil(manager.usedHeight) + source.vertical * 2
        measured = height
        return height
    }
}
