import PitonKit
import SwiftUI
import Testing

@testable import PitonUI

/// How tall a picker may get: every picker's shared limit, and the command palette's rows under it.
@MainActor
struct PickerHeightTests {
    private let theme = Theme(Theme.builtIn, appearance: .dark)

    private func rows(_ count: Double) -> CGFloat {
        RowMetrics(theme: theme).height(rows: count) + 2 * theme.length("row.inset")
    }

    @Test func aShortWindowLimitsByItsShareAndATallOneByTheMaximum() {
        let offset = theme.length("overlay.offset")
        let share: CGFloat = 800 * theme.number("picker.height") - offset
        let most: CGFloat = theme.length("picker.max.height") - offset
        #expect(PickerHeight.room(window: 800, theme: theme) == share)
        #expect(PickerHeight.room(window: 1296, theme: theme) == most)
        #expect(PickerHeight.room(window: 3000, theme: theme) == most)
    }

    @Test func aListTakesTheRoomOrStopsAtItsRows() {
        #expect(PickerHeight.shared.list(room: 700, theme: theme) == rows(3)...700)
        #expect(PickerHeight.rows.list(room: 700, theme: theme) == rows(3)...rows(10))
    }

    @Test func theRowsStayWithinTheRoom() {
        #expect(PickerHeight.rows.list(room: 200, theme: theme) == rows(3)...200)
    }

    @Test(arguments: [PickerHeight.shared, .rows])
    func aListNeverGoesUnderItsMinimum(limit: PickerHeight) {
        #expect(limit.list(room: 10, theme: theme) == rows(3)...rows(3))
    }
}
