import Foundation

/// A diff's rows as two sides, the old version and the new, row for row: a change's removed lines beside its added ones,
/// the shorter side filled with blank rows.
public struct SideBySide: Sendable, Hashable {
    public private(set) var old: [CodeRow] = []
    public private(set) var new: [CodeRow] = []

    public init(_ rows: [CodeRow]) {
        // The change being read: its sides are evened out where it ends.
        var removed: [CodeRow] = []
        var added: [CodeRow] = []
        func endChange() {
            let height = max(removed.count, added.count)
            old += removed + Array(repeating: .blank, count: height - removed.count)
            new += added + Array(repeating: .blank, count: height - added.count)
            removed = []
            added = []
        }
        for row in rows {
            switch row {
            case .line(let line):
                let (before, after) = Self.numbers(line.number)
                let side = { (number: CodeLine.Number?) in
                    CodeRow.line(
                        CodeLine(
                            runs: line.runs, number: number, change: line.change, changedParts: line.changedParts))
                }
                let (left, right) = (side(before), side(after))
                switch line.change {
                case .none:
                    endChange()
                    old.append(left)
                    new.append(right)
                case .removed:
                    // A removal after an addition starts another change.
                    if !added.isEmpty { endChange() }
                    removed.append(left)
                case .added: added.append(right)
                }
            case .gap, .omitted, .blank:
                endChange()
                old.append(row)
                new.append(row)
            }
        }
        endChange()
    }

    private static func numbers(_ number: CodeLine.Number?) -> (CodeLine.Number?, CodeLine.Number?) {
        switch number {
        case .pair(let old, let new): (old.map { .one($0) }, new.map { .one($0) })
        case .one(let line): (.one(line), .one(line))
        case nil: (nil, nil)
        }
    }
}
