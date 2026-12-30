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

private func appRun(_ name: String, _ state: JSON, _ more: [String: JSON] = [:]) -> JSON {
    .object(["name": .string(name), "state": state, "since": 1, "host": false, "opens": false].merging(more) { $1 })
}

private func macApp(_ name: String, _ update: [String: JSON], state: String = "ready") -> JSON {
    let update = JSON.object(update.merging(["at": 1_793_350_020_000]) { $1 })
    return appRun(name, ["kind": .string(state)], ["host": true, "opens": true, "update": update])
}

private let address: [String: JSON] = ["address": "http://localhost:5173", "opens": true]

private let onTheMac = Endpoint.local(socket: "/nowhere")
private let elsewhere = Endpoint.remote(url: URL(string: "ws://mac:7357")!)

private func appRuns(_ name: String, _ about: String, _ runs: [JSON], at endpoint: Endpoint = onTheMac) -> Screen {
    Screen("widgets/app-runs-\(name)", about, .mac(fitting: 340)) { stage in
        let runs = try JSON.array(runs).decode([AppRun].self)
        return AppRunsForm(runs: runs, endpoint: endpoint).inAppWindow(stage)
    }
}

private struct AppRunsForm: View {
    let runs: [AppRun]
    let endpoint: Endpoint
    @Environment(\.theme) private var theme

    var body: some View {
        AppRunsWidget(runs: runs, endpoint: endpoint) { _, _ in }
            .frame(width: 300)
            .padding(theme.space.l)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .background(theme.base)
    }
}

private func work(_ name: String, _ about: String, _ work: JSON, problems: JSON = []) -> Screen {
    Screen("widgets/work-\(name)", about, .mac(fitting: 660)) { stage in
        WorkForms(
            work: try work.decode(SessionContext.Work.self),
            problems: try problems.decode([SessionContext.Problem].self)
        ).inAppWindow(stage)
    }
}

/// The Work widget in both its forms: the default one, then the extended one.
private struct WorkForms: View {
    let work: SessionContext.Work
    let problems: [SessionContext.Problem]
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
        WorkWidget(work: work, checkedAt: nil, problems: problems, extended: extended, extends: true).frame(width: 300)
    }
}

private let workPull: JSON = [
    "number": 563, "url": "https://github.com/me/app/pull/563", "state": "open", "checks": "passing",
]

private func tracked(_ stage: JSON, status: JSON) -> JSON {
    [
        "current": [
            "item": [
                "reference": "#514", "title": "Add a context panel", "url": "https://github.com/me/app/issues/514",
                "status": status, "stage": stage,
            ],
            "pull_request": workPull,
        ],
        "branch": ["kind": "working", "name": "514-context", "target": "main"],
    ]
}

/// A session's widgets in states of their own. All of them together are beside `window/idle`'s conversation.
let widgetScreens: [Screen] = [
    work("tracked", "A Task in review", tracked("ready", status: "In Review")),
    work(
        "blocked", "A Task that waits for an issue and a local Task",
        [
            "current": [
                "item": [
                    "reference": "#514", "title": "Add a context panel",
                    "url": "https://github.com/me/app/issues/514", "status": "In Progress", "stage": "blocked",
                ],
                "blocked_by": [
                    [
                        "reference": "#500", "title": "Keep the relations between every kind of work",
                        "url": "https://github.com/me/app/issues/500",
                    ],
                    ["title": "Tidy up the importer"],
                ],
            ],
            "branch": ["kind": "working", "name": "514-context", "target": "main"],
        ]),
    work(
        "local", "A local Task: no reference, link, or Status",
        [
            "current": ["item": ["title": "Tidy up the importer", "stage": "implementing"]],
            "branch": ["kind": "working", "name": "20261229-tidy-up", "target": "main"],
        ]),
    work(
        "unpublished", "A Status the tracker doesn't have yet", tracked("ready", status: "In Review"),
        problems: [["role": "tracker", "during": "write", "message": "#514 isn't on the Project board (me 2)"]]),
    environment("fine", "Every MCP server connected", ["github", "piton", "slack"].map(connected)),
    environment("failed", "One that failed", [failed("github"), connected("piton"), connected("slack")]),
    environment(
        "several", "Two that failed and a sign-in", [failed("github"), failed("linear"), connected("piton"), signIn]),
    environment("many", "More broken than fit", [failed("a"), failed("linear-dev"), failed("wakes-up"), signIn]),
    environment("names", "Long names", [failed("linear-dev"), signIn, failed("a-server-with-a-long-name")]),
    environment("off", "One turned off", [connected("github"), off, connected("piton")]),
    appRuns("ready", "A web app that runs", [appRun("web", ["kind": "ready"], address)]),
    appRuns("elsewhere", "The same on another device", [appRun("web", ["kind": "ready"], address)], at: elsewhere),
    appRuns(
        "several", "One starting, one on the host, one stopped",
        [
            appRun("web", ["kind": "starting"], address),
            appRun("dev", ["kind": "ready"], ["host": true]),
            appRun("a-storybook-with-a-long-name", ["kind": "stopped"]),
        ]),
    appRuns(
        "updated", "Mac apps that follow their code: hot reloaded, opened again, not built, and building",
        [
            macApp("reloaded", ["kind": "reloaded", "views": ["ConnectionView", "HostRow"]]),
            macApp("relaunched", ["kind": "relaunched", "because": "HostRow.swift: more than a body changed"]),
            macApp(
                "kept",
                [
                    "kind": "kept",
                    "because":
                        "Sources/Hosts/ConnectionView.swift:21:71: error: cannot find 'adress' in scope\nSources/Hosts/HostRow.swift:8:13: error: no exact matches in call to initializer",
                ]),
            macApp("building", ["kind": "reloaded", "views": ["HostRow"]], state: "reloading"),
        ]),
    appRuns(
        "failed", "One that failed",
        [
            appRun(
                "web", ["kind": "failed", "step": "seed", "reason": "its command ended with exit code 7"],
                [
                    "output":
                        "[piton] seed: pnpm db:seed \"$PITON_SEED\"\nReading seeds/two-users.json\nerror: no such table: accounts in /Users/me/Projects/app/db.sqlite\n[piton] seed failed: its command ended with exit code 7"
                ])
        ]),
]
