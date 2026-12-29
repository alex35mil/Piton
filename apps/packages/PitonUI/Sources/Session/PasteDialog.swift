import PitonKit
import SwiftUI

/// A prompt box's paste, opened from its chip or by Open Paste: its whole text to read. ↩ puts the text in the box in the chip's place, to edit it there.
struct PasteDialog: View {
    let paste: Paste
    let close: () -> Void
    let unfold: () -> Void
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        PitonDialog(
            title: paste.label,
            actions: [DialogAction(title: "Edit as Text", primary: true, run: unfold)],
            content: text, cancel: DialogCancel(title: "Close", run: close)
        )
    }

    private var text: some View {
        let code = MarkdownCode(paste)
        return PitonTextView(
            source: CodeText(
                rows: CodeRow.plain(code.code),
                style: CodeStyle.cached(theme: theme, typography: typography, size: .footnote), inset: 0, minWidth: 0,
                trailing: 0, wraps: true, kind: code.kind)
        )
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
