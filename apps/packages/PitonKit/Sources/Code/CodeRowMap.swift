import Foundation

/// Where each row of code sits, from the rows' kinds alone: every line has one height and every fold another, so nothing
/// has to be laid out to know a document's height, a row's place, or the row at a place.
public struct CodeRowMap: Sendable, Hashable {
    public let count: Int
    /// A line's height and a fold's, each with the room after it.
    private let line: Double
    private let fold: Double
    /// The room after a row; the last one has none.
    private let spacing: Double
    /// The folds' rows, in order.
    private let folds: [Int]

    public init(_ rows: [CodeRow], line: Double, fold: Double, spacing: Double) {
        count = rows.count
        self.line = line + spacing
        self.fold = fold + spacing
        self.spacing = spacing
        folds = rows.indices.filter { index in
            switch rows[index] {
            case .gap, .omitted: true
            case .line, .blank: false
            }
        }
    }

    public var height: Double { count == 0 ? 0 : top(of: count) - spacing }

    /// The row's top edge; for `count`, the end of the last row and the room after it.
    public func top(of row: Int) -> Double {
        // The folds before it.
        var (low, high) = (0, folds.count)
        while low < high {
            let middle = (low + high) / 2
            if folds[middle] < row { low = middle + 1 } else { high = middle }
        }
        return Double(row) * line + Double(low) * (fold - line)
    }

    /// The row at `y`, the nearest one past either end; nil without rows.
    public func row(at y: Double) -> Int? {
        guard count > 0 else { return nil }
        var (low, high) = (0, count - 1)
        while low < high {
            let middle = (low + high + 1) / 2
            if top(of: middle) <= y { low = middle } else { high = middle - 1 }
        }
        return low
    }

    /// The rows that show between `top` and `bottom`.
    public func rows(from top: Double, to bottom: Double) -> Range<Int> {
        guard bottom > top, bottom > 0, top < self.top(of: count), let first = row(at: top), let last = row(at: bottom)
        else { return 0..<0 }
        return first..<last + 1
    }
}
