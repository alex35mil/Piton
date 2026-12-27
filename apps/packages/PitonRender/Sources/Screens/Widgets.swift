import PitonKit
import SwiftUI

@testable import PitonUI

private func connected(_ name: String) -> JSON {
    ["name": .string(name), "state": ["kind": "connected", "tools": 7]]
}

private func failed(_ name: String) -> JSON {
    [
        "name": .string(name),
        "state": [
            "kind": "failed", "details": "The server didn't answer within 60 seconds. Piton keeps trying.",
            "error": "MCP request timed out after 60000ms",
        ],
    ]
}

private let signIn: JSON = ["name": "slack", "state": ["kind": "needs_sign_in", "by_provider": false]]
private let off: JSON = ["name": "old-notes", "state": ["kind": "off"]]

/// The Environment widget in both its forms: the default one, then the extended one.
private struct EnvironmentForms: View {
    let environment: SessionContext.Environment
    @State private var first = false
    @State private var second = true
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(alignment: .top, spacing: theme.space.l) {
            form($first)
            form($second)
        }
        .padding(theme.space.l)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(theme.base)
    }

    private func form(_ extended: Binding<Bool>) -> some View {
        EnvironmentWidget(environment: environment, act: { _, _ in }, extended: extended).frame(width: 300)
    }
}

private func environment(_ name: String, _ about: String, _ servers: [JSON]) -> Screen {
    let json: JSON = [
        "runtime": ["kind": "sandbox", "profile": "default", "presets": ["rust", "pi-claude-code"]],
        "clients": [["kind": "app", "device": "mac", "name": "Studio"], ["kind": "app", "device": "iphone"]],
        "fnox": ["state": "on", "secrets": []], "mcp": .array(servers),
    ]
    return Screen("widgets/environment-\(name)", about, .mac(fitting: 660)) { stage in
        EnvironmentForms(environment: try json.decode(SessionContext.Environment.self)).inAppWindow(stage)
    }
}

/// A session's widgets in states of their own. All of them together are beside `window/idle`'s conversation.
let widgetScreens: [Screen] = [
    environment("fine", "Every MCP server connected", ["github", "piton", "slack"].map(connected)),
    environment("failed", "One that failed", [failed("github"), connected("piton"), connected("slack")]),
    environment(
        "several", "Two that failed and a sign-in", [failed("github"), failed("linear"), connected("piton"), signIn]),
    environment("many", "More broken than fit", [failed("a"), failed("linear-dev"), failed("wakes-up"), signIn]),
    environment("names", "Long names", [failed("linear-dev"), signIn, failed("a-server-with-a-long-name")]),
    environment("off", "One turned off", [connected("github"), off, connected("piton")]),
]
