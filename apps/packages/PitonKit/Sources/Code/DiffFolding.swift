import Foundation

/// Which of a diff's unchanged lines show: `context` lines on each side of a change, and the folds the user opened. The
/// rest is folded (`CodeRow.change`).
public struct DiffFolding: Sendable, Hashable {
    /// The lines a step shows more or fewer.
    public static let step = 5
    /// The lines a diff opens with, as the core's own diffs have: the fewest it shows.
    public static let standard = 3

    public private(set) var context = DiffFolding.standard
    /// The folds opened whole, each by the number, in the new version, of the first line of its unchanged stretch: the
    /// same fold whatever the context.
    private var opened: Set<Int> = []

    public init() {}

    public var canShowLess: Bool { context > Self.standard || !opened.isEmpty }

    /// Whether some of `diff`'s unchanged lines are folded.
    public func folds(_ diff: CodeDiff) -> Bool {
        diff.blocks.enumerated().contains { index, block in
            switch block {
            case .same(_, let new, let lines):
                let (head, tail) = shown(lines, at: new, first: index == 0, last: index == diff.blocks.count - 1)
                return head + tail < lines
            case .changed, .gap: return false
            }
        }
    }

    public mutating func showMore() { context += Self.step }

    /// Fewer lines, never fewer than it opened with, and the folds that were opened closed again.
    public mutating func showLess() {
        context = max(context - Self.step, Self.standard)
        opened = []
    }

    public mutating func open(_ fold: Int) { opened.insert(fold) }

    /// How many lines show at the start and the end of an unchanged stretch of `lines` lines; the ones between are folded.
    /// `first` and `last`: whether it's the diff's first or last stretch, with no change on that side.
    func shown(_ lines: Int, at start: Int, first: Bool, last: Bool) -> (head: Int, tail: Int) {
        guard !opened.contains(start) else { return (lines, 0) }
        let head = first ? 0 : min(context, lines)
        return (head, last ? 0 : min(context, lines - head))
    }
}
