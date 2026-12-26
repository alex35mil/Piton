import PitonKit
import SwiftUI

/// A diff as two columns of code, the old version beside the new (`SideBySide`): they scroll down together, and each
/// scrolls sideways by itself. A selection stays in its column.
struct PitonSideBySideCode: View {
    private let sides: SideBySide
    private let openFold: ((Int) -> Void)?
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    /// Whether two sides fit in `width`: each with 72 characters of code and its gutter (a line number and a marker), as a
    /// laptop's full screen has at the default size.
    static func fits(in width: CGFloat, style: CodeStyle) -> Bool { width >= 2 * (72 + 8) * style.digit }

    init(_ rows: [CodeRow], openFold: ((Int) -> Void)? = nil) {
        sides = SideBySide(rows)
        self.openFold = openFold
    }

    var body: some View {
        CodeCanvas(
            columns: [sides.old, sides.new],
            style: CodeStyle.cached(theme: theme, typography: typography, size: .footnote), layout: .sides,
            horizontal: PitonCode.horizontal(.tight, theme: theme), vertical: PitonCode.vertical(.tight, theme: theme),
            edge: (theme.resolvedColor("color.border"), theme.borderWidth), open: openFold)
    }
}
