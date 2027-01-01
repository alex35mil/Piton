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

private func folder(_ asked: TrustNeeded.Asked) -> TrustNeeded {
    let grants = [
        #"sandbox.filesystem."~/.cargo" = "write""#, #"sessions.defaults.runtime = "host""#,
        #"tools.permissions.allow "bash(git *)""#,
    ]
    return TrustNeeded(
        about: .folder, source: "/Users/me/work", repository: 1, asked: asked, grants: grants,
        // Only a trusted folder that gained some has new ones among others.
        added: asked == .newGrants ? [grants[1]] : grants,
        resources: .init(pi: [".agents/skills"], mcpServers: ["docs"]))
}

private func repository(_ asked: TrustNeeded.Asked) -> TrustNeeded {
    TrustNeeded(
        about: .repository, source: "/Users/me/work/app", repository: 2, asked: asked,
        grants: [".piton/config.local.toml comes with the repository", #"sandbox.presets "rust""#],
        added: [".piton/config.local.toml comes with the repository", #"sandbox.presets "rust""#],
        resources: .init(pi: [".pi/extensions"], mcpServers: ["docs"]))
}

private func fnox(_ asked: TrustNeeded.Asked) -> TrustNeeded {
    let grants = [
        "DEPLOY_TOKEN goes to deploy.example.com", "GITHUB_TOKEN goes to api.github.com",
        "fnox.toml (SHA-256 5f1d7a84db00d2fce00b31a7fc73224f)",
        #"providers.team = { type = "lua", plugin = "./tools/team.lua" }"#,
        "providers.team runs a program: only the files listed here are watched, others it uses can change without a "
            + "question, also by an agent",
        #"secrets.DEPLOY_TOKEN = { provider = "op", value = "op://Work/Deploy/token" }"#,
        "tools/team.lua (SHA-256 0cc175b9c0f1b6a831c399e269772661)",
    ]
    return TrustNeeded(
        about: .fnox, source: "/Users/me/work/app", repository: 3, asked: asked, grants: grants, added: grants,
        resources: .init(pi: [], mcpServers: []))
}

/// The Assistant before its first message, whose folder needs the user's trust: there's no project to answer for.
private struct LoneAssistant: View {
    let store: Store

    var body: some View {
        if let chat = store.chats.first(where: { $0.subject == .app }) {
            ChatContent(store: store, chat: chat)
        }
    }
}

private let refusedAssistant: FixtureData = {
    var data = Fixtures.app()
    data.replies["chat.send"] = [
        "trust_needed": [
            "about": "repository", "source": "/Users/me/.local/share/piton/chat", "repository": 4,
            "asked": "another_repository", "grants": [#"sandbox.presets "rust""#],
            "added": [#"sandbox.presets "rust""#],
            "resources": ["pi": [".pi/extensions"], "mcp_servers": []],
        ]
    ]
    return data
}()

let trustScreens: [Screen] = [
    Screen(
        "trust/assistant", "The Assistant's first message when its folder needs the user's trust", .both(860, 700),
        data: refusedAssistant, steps: ["click Message Assistant\u{2026}", "type Hello", "key return", "wait 300"]
    ) { LoneAssistant(store: $0.store).inAppWindow($0) },
    Screen("trust/fnox", "Whether the fnox files in a repository are trusted", .both(900, 620)) { stage in
        TrustQuestions(questions: [fnox(.firstTime)]).inAppWindow(stage)
    },
    Screen("trust/another-fnox", "The same, for another repository than before", .both(900, 620)) { stage in
        TrustQuestions(questions: [fnox(.anotherRepository)]).inAppWindow(stage)
    },
    Screen("trust/repository", "Whether a project's repository is trusted", .both(900, 620)) { stage in
        TrustQuestions(questions: [repository(.firstTime)]).inAppWindow(stage)
    },
    Screen("trust/another-repository", "The same, for another repository than before", .both(900, 620)) { stage in
        TrustQuestions(questions: [repository(.anotherRepository)]).inAppWindow(stage)
    },
    Screen("trust/another-folder", "A folder's settings from another repository than before", .both(900, 620)) {
        stage in
        TrustQuestions(questions: [folder(.anotherRepository)]).inAppWindow(stage)
    },
    Screen(
        "trust/folder", "Whether the settings of a folder above are the user's, then the project's question",
        .both(900, 620)
    ) { stage in
        TrustQuestions(questions: [folder(.newGrants), repository(.firstTime)]).inAppWindow(stage)
    },
]
