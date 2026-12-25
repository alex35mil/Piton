import PitonKit
import SwiftUI

/// The change a question is about, in the Inspector: its path and its whole diff, long lines wrapped, so ↑ and ↓ read all
/// of it.
struct ChangeInspector: View {
    let change: FileDiff
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        InspectorFrame {
            Text(URL(fileURLWithPath: change.path).lastPathComponent)
                .font(typography.data(.callout))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
        } actions: {
            PitonCopyButton("Copy diff", look: .control, copiedElsewhere: actions.copiedInspected) {
                CodeRow.text(CodeRow.diff(change.diff))
            }
        } content: {
            ScrollView {
                VStack(alignment: .leading, spacing: theme.space.s) {
                    Text(change.path)
                        .font(typography.data(.footnote))
                        .foregroundStyle(theme.dim)
                        .textSelection(.enabled)
                        .padding(.horizontal, theme.space.m)
                    PitonCode(CodeRow.diff(change.diff), height: .whole, wraps: true)
                }
                .padding(.vertical, theme.space.m)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrolls(by: actions.inspectorScroll)
        }
    }
}
