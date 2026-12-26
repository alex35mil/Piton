import PitonKit
import SwiftUI

/// The files a question would change, in the Inspector: each one's path and whole diff, long lines wrapped, so ↑ and ↓
/// read all of them.
struct ChangesInspector: View {
    let files: [FileDiff]
    /// What the copy button gives.
    let copy: String
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        InspectorFrame(actions: .changes) {
            EmptyView()
        } center: {
            Text(title)
                .font(typography.data(.callout))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
        } trailing: {
            PitonCopyButton(
                files.count == 1 ? "Copy diff" : "Copy diffs", look: .control, copiedElsewhere: actions.copiedInspected
            ) { copy }
        } content: {
            ScrollView {
                VStack(alignment: .leading, spacing: theme.space.l) {
                    ForEach(Array(files.enumerated()), id: \.offset) { _, file in
                        VStack(alignment: .leading, spacing: theme.space.s) {
                            Text(file.path)
                                .font(typography.data(.footnote))
                                .foregroundStyle(theme.dim)
                                .textSelection(.enabled)
                                .padding(.horizontal, theme.space.m)
                            DiffRows(CodeRow.diff(file.diff))
                        }
                    }
                }
                .padding(.vertical, theme.space.m)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(KeyScrollAnchor(scroller: actions.inspectorScroller))
        }
    }

    private var title: String {
        files.count == 1 ? URL(fileURLWithPath: files[0].path).lastPathComponent : "\(files.count) files"
    }
}

/// A file's whole diff, its long lines wrapped. A change that no line shows says so.
struct DiffRows: View {
    let rows: [CodeRow]
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(_ rows: [CodeRow]) { self.rows = rows }

    var body: some View {
        let changes = rows.contains { row in
            switch row {
            case .line(let line): line.change != .none
            case .gap, .omitted, .blank: false
            }
        }
        if changes {
            PitonCode(rows, height: .wrapped)
        } else {
            Text("No line changes: only line endings do, or the file is empty.")
                .font(typography.data(.footnote))
                .foregroundStyle(theme.dim)
                .padding(theme.space.s)
        }
    }
}
