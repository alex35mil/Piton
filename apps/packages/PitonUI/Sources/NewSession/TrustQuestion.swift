import PitonKit
import SwiftUI

extension TrustNeeded: Identifiable {
    public var id: String { "\(about.rawValue) \(repository)\n" + grants.joined(separator: "\n") }
}

/// Asks whether to trust a repository, a folder's settings above it, or the fnox files in one, before the first session there, as a dialog over
/// everything: the grants (new ones marked) and what pi would load. Trust is the primary action. `answer` gets the decision, or nil to
/// cancel.
struct TrustQuestion: View {
    let needed: TrustNeeded
    let answer: (TrustDecision?) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        PitonDialog(
            title: title,
            message: why + message,
            actions: [
                DialogAction(title: "Don't Trust", role: .danger) { answer(.declined) },
                DialogAction(title: "Trust", primary: true) { answer(.trusted) },
            ],
            content: details
        ) { answer(nil) }
    }

    private var title: String {
        let name = URL(fileURLWithPath: needed.source).lastPathComponent
        return switch needed.about {
        case .repository: "Trust \(name)?"
        case .folder: "Trust Settings in \(name)?"
        case .fnox: "Trust fnox Files for \(name)?"
        }
    }

    /// What the user should know first: a place they answered for before asks again.
    private var why: String {
        switch (needed.asked, needed.about) {
        case (.firstTime, _), (.newGrants, _): ""
        case (.anotherRepository, .repository):
            "This isn't the repository you answered for before: another one is in its folder now. "
        case (.anotherRepository, .folder):
            "These settings come from another repository than the one you answered for before. "
        case (.anotherRepository, .fnox):
            "This isn't the repository you answered for before, though the files say the same. "
        }
    }

    private var message: String {
        switch needed.about {
        case .repository:
            "Trusting it applies its committed grants and lets pi load its project files. Its restrictions apply either way."
        case .folder:
            """
            The settings in \(needed.source) are in a Git repository, so Piton can't tell whether they're yours. If you \
            trust them, they count as yours in every project below that folder. Their restrictions apply either way.
            """
        case .fnox:
            """
            fnox sends your secrets where these files say, and runs what they name outside the sandbox. They're in a Git \
            repository, so check them first. Piton asks again when they change. If you don't trust them, sessions start \
            with your own fnox files only.
            """
        }
    }

    private var grantsTitle: String {
        switch needed.about {
        case .repository: "Committed grants"
        case .folder: "Grants"
        case .fnox: "What they do"
        }
    }

    private var filesNote: String? {
        switch needed.about {
        case .repository: "Extensions run code in pi's process."
        // Only skills, and none.
        case .folder, .fnox: nil
        }
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: theme.space.m) {
            if !needed.grants.isEmpty {
                group(grantsTitle) {
                    ForEach(needed.grants, id: \.self) { grant in
                        HStack(spacing: theme.space.s) {
                            Text(grant).font(theme.typography.data(.caption)).foregroundStyle(theme.text)
                            if needed.isNew(grant) { PitonBadge("new", role: .warning) }
                        }
                    }
                }
            }
            if !needed.resources.pi.isEmpty {
                group("pi's project files", note: filesNote) {
                    ForEach(needed.resources.pi, id: \.self) { file in
                        Text(file).font(theme.typography.data(.caption)).foregroundStyle(theme.text)
                    }
                }
            }
            if !needed.resources.mcpServers.isEmpty {
                group("MCP servers") {
                    ForEach(needed.resources.mcpServers, id: \.self) { server in
                        Text(server).font(theme.typography.data(.caption)).foregroundStyle(theme.text)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func group<Rows: View>(_ title: String, note: String? = nil, @ViewBuilder rows: () -> Rows) -> some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            SectionLabel(title)
            rows()
            if let note {
                Text(note).font(theme.typography.content(.footnote)).foregroundStyle(theme.dim)
            }
        }
    }
}

extension ModalDialog {
    /// The trust question as the window's dialog: `answer` gets the decision, or nil when it's canceled (the button,
    /// Esc, ⌘W, a click outside).
    static func trust(_ needed: TrustNeeded, answer: @escaping (TrustDecision?) -> Void) -> ModalDialog {
        ModalDialog(TrustQuestion(needed: needed, answer: answer)) { answer(nil) }
    }
}
