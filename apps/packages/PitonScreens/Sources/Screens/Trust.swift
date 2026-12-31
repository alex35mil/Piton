import PitonKit
import SwiftUI

@testable import PitonUI

/// The trust questions a project asks one after another, over the window; the content says what was answered.
private struct TrustQuestions: View {
    let questions: [TrustNeeded]
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @State private var answers: [String] = []

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            ForEach(Array(answers.enumerated()), id: \.offset) { Text($0.element).foregroundStyle(theme.text) }
        }
        .padding(theme.space.l)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.surface(.base))
        .onAppear { ask(questions[...]) }
    }

    private func ask(_ left: ArraySlice<TrustNeeded>) {
        guard let needed = left.first else { return }
        actions.dialog = .trust(needed) { decision in
            actions.dialog = nil
            answers.append("\(needed.about.rawValue): \(decision?.rawValue ?? "cancelled")")
            guard decision != nil else { return }
            // The next question comes with the host's answer.
            Task {
                try? await Task.sleep(for: .milliseconds(50))
                ask(left.dropFirst())
            }
        }
    }
}

private let folder = TrustNeeded(
    about: .folder, source: "/Users/me/work",
    grants: [
        #"sandbox.filesystem."~/.cargo" = "write""#, #"sessions.defaults.runtime = "host""#,
        #"tools.permissions.allow "bash(git *)""#,
    ],
    added: [#"sessions.defaults.runtime = "host""#],
    resources: .init(pi: [".agents/skills"], mcpServers: ["docs"]))

private let repository = TrustNeeded(
    about: .repository, source: "/Users/me/work/app",
    grants: [".piton/config.local.toml comes with the repository", #"sandbox.presets "rust""#],
    added: [".piton/config.local.toml comes with the repository", #"sandbox.presets "rust""#],
    resources: .init(pi: [".pi/extensions"], mcpServers: ["docs"]))

let trustScreens: [Screen] = [
    Screen("trust/repository", "Whether a project's repository is trusted", .both(900, 620)) { stage in
        TrustQuestions(questions: [repository]).inAppWindow(stage)
    },
    Screen(
        "trust/folder", "Whether the settings of a folder above are the user's, then the project's question",
        .both(900, 620)
    ) { stage in
        TrustQuestions(questions: [folder, repository]).inAppWindow(stage)
    },
]
