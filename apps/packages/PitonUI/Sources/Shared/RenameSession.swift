import PitonKit
import SwiftUI

/// Asks for a session's new title, in the window's dialog (`ActionHandler.rename`): a field holding the current title,
/// focused, where ↩ renames as Rename does. Rename waits for a title that isn't blank. `rename` gets the trimmed title.
struct RenameSessionDialog: View {
    let session: SessionEntry
    let close: () -> Void
    let rename: (String) -> Void
    @State private var title: String

    init(session: SessionEntry, close: @escaping () -> Void, rename: @escaping (String) -> Void) {
        self.session = session
        self.close = close
        self.rename = rename
        _title = State(initialValue: session.title ?? "")
    }

    private var trimmed: String { title.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        PitonDialog(
            title: "Rename Session",
            actions: [DialogAction(title: "Rename", primary: true, disabled: trimmed.isEmpty, run: submit)],
            focus: .content,
            content: PitonTextField("Title", text: $title, focusOnAppear: true)
                .onSubmit(submit),
            cancel: close
        )
    }

    private func submit() {
        guard !trimmed.isEmpty else { return }
        rename(trimmed)
    }
}

extension SessionEntry {
    /// Its title in quotes, or "It": how a question about it names it.
    var quotedTitle: String { title.map { "“\($0)”" } ?? "It" }
}
