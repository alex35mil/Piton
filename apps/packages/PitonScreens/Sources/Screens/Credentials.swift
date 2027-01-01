import PitonKit
import SwiftUI

@testable import PitonUI

/// Refresh Credentials over an empty window, as the command palette opens it.
private struct RefreshingCredentials: View {
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme

    var body: some View {
        theme.surface(.base)
            .onAppear { actions.refreshCredentials() }
    }
}

/// What the host lists, and how a refresh ends there.
private func credentials(_ listing: JSON, restarted: JSON = []) -> FixtureData {
    var data = Fixtures.app()
    guard case .object(var line) = data.daemon, case .object(var state)? = line["state"] else {
        preconditionFailure("the fixture's daemon line has no state")
    }
    // The fixture's has one waiting.
    state["credential_refresh"] = ["state": "none"]
    line["state"] = .object(state)
    data.daemon = .object(line)
    data.replies["credentials.list"] = listing
    data.replies["credentials.refresh"] = ["state": "done", "restarted": restarted, "failed": []]
    return data
}

private let inUse = credentials(
    [
        "state": "ready",
        "secrets": [
            ["secret": "CLAUDE_CODE_OAUTH_TOKEN", "sessions": [1, 2]], ["secret": "GITHUB_TOKEN", "sessions": [1]],
        ],
        "sessions": [
            ["session": 1, "title": "Add search", "status": "idle"],
            ["session": 2, "title": "Fix the build", "status": "idle"],
        ],
    ], restarted: [1, 2])

/// No session is behind fnox's proxy, and the host keeps a token of its own.
private let ownTokens = credentials(["state": "ready", "secrets": [], "sessions": []])

private let nothing = credentials(["state": "fnox_off"])

private func screen(_ name: String, _ about: String, _ data: FixtureData, steps: [String] = []) -> Screen {
    Screen("credentials/\(name)", about, .both(900, 620), data: data, steps: steps) { stage in
        RefreshingCredentials().inAppWindow(stage)
    }
}

let credentialScreens: [Screen] = [
    screen("in-use", "Refresh Credentials with secrets that sessions use", inUse),
    screen("own-tokens", "The same when only Piton itself keeps tokens", ownTokens),
    screen("nothing", "The same with nothing to refresh", nothing),
    screen("refreshed", "After a refresh that restarted sessions", inUse, steps: ["key return", "wait 300"]),
    screen("refreshed-own", "After a refresh of Piton's own tokens", ownTokens, steps: ["key return", "wait 300"]),
]
