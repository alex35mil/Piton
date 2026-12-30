import PitonKit
import SwiftUI

/// Work › History at the end of the Work widget: the items the session took up, in order, as one flat list, each with its
/// pull requests under it. Collapsed, one row (`History  3 tasks / 4 PRs`, each counted once); extended, a row per item,
/// the current one lit with a `Now` chip, the others with where they stand, a finished one with when it finished, and
/// under each its pull requests with their state. A click on an item opens it (`LinkedWorkRow`), on a pull request the pull
/// request.
struct WorkHistoryRows: View {
    let history: SessionContext.WorkHistory
    let extended: Bool
    @Environment(\.theme) private var theme

    var body: some View {
        PitonWidgetDivider()
        if extended {
            PitonWidgetRow("History", symbol: .work(.history))
            ForEach(Array(history.items.enumerated()), id: \.offset) { _, item in
                row(item)
                ForEach(item.pullRequests) { pull in
                    WorkPullRow(pull: pull, placement: .history)
                }
            }
        } else {
            PitonWidgetRow("History", symbol: .work(.history)) {
                Text(Self.counts(history)).font(theme.typography.data(.widget(.value))).monospacedDigit()
                    .foregroundStyle(theme.secondary)
            }
        }
    }

    private func row(_ item: SessionContext.HistoryItem) -> some View {
        LinkedWorkRow(work: item.work, current: item.state == .current) {
            switch item.state {
            case .finished(let changedAt?):
                Text(Self.time(changedAt)).font(theme.typography.data(.widget(.value))).monospacedDigit()
            case .current, .open, .finished(nil): EmptyView()
            }
        }
    }

    /// `3 tasks / 4 PRs`, singular for one.
    static func counts(_ history: SessionContext.WorkHistory) -> String {
        let tasks = history.tasks == 1 ? "1 task" : "\(history.tasks) tasks"
        let pulls = history.pullRequests == 1 ? "1 PR" : "\(history.pullRequests) PRs"
        return "\(tasks) / \(pulls)"
    }

    /// When it finished: the time today, the date before.
    private static func time(_ ms: UInt64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        return Calendar.current.isDateInToday(date)
            ? date.formatted(date: .omitted, time: .shortened) : date.formatted(.dateTime.month(.abbreviated).day())
    }
}
