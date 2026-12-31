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

private func projectApp(_ name: String, _ state: JSON, _ more: [String: JSON] = [:]) -> JSON {
    .object(["name": .string(name), "state": state, "since": 1, "host": false, "opens": false].merging(more) { $1 })
}

private func macApp(_ name: String, _ update: [String: JSON], state: String = "ready") -> JSON {
    let update = JSON.object(update.merging(["at": 1_793_350_020_000]) { $1 })
    return projectApp(name, ["kind": .string(state)], ["host": true, "opens": true, "update": update])
}

private let address: [String: JSON] = ["address": "http://localhost:5173", "opens": true]

private let onTheMac = Endpoint.local(socket: "/nowhere")
private let elsewhere = Endpoint.remote(url: URL(string: "ws://mac:7357")!)

private func projectApps(_ name: String, _ about: String, _ runs: [JSON], at endpoint: Endpoint = onTheMac) -> Screen {
    Screen("widgets/apps-\(name)", about, .mac(fitting: 340)) { stage in
        let runs = try JSON.array(runs).decode([ProjectApp].self)
        return ProjectAppsForm(runs: runs, endpoint: endpoint).inAppWindow(stage)
    }
}

private struct ProjectAppsForm: View {
    let runs: [ProjectApp]
    let endpoint: Endpoint
    @Environment(\.theme) private var theme

    var body: some View {
        ProjectAppsWidget(runs: runs, endpoint: endpoint) { _, _ in }
            .frame(width: 300)
            .padding(theme.space.l)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .background(theme.base)
    }
}

/// The Work widget of session `key`, over `Fixtures.stages`: what it links to are that list's sessions, by key.
private func work(
    _ name: String, _ about: String, of key: SessionKey, _ work: JSON, problems: JSON = [], steps: [String] = []
) -> Screen {
    Screen("widgets/work-\(name)", about, .mac(fitting: 660), data: Fixtures.stages, steps: steps) { stage in
        WorkForms(
            store: stage.store, key: key, work: try work.decode(SessionContext.Work.self),
            problems: try problems.decode([SessionContext.Problem].self)
        ).inAppWindow(stage)
    }
}

/// The Work widget in both its forms: the default one, then the extended one.
private struct WorkForms: View {
    let store: Store
    let key: SessionKey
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
        WorkWidget(
            work: work, session: store.entry(key), checkedAt: nil, problems: problems, extended: extended, extends: true
        ).frame(width: 300)
    }
}

private let workPull: JSON = [
    "number": 563, "url": "https://github.com/me/app/pull/563", "state": "open", "checks": "passing",
]

private func item(_ number: Int, _ title: String) -> JSON {
    [
        "reference": .string("#\(number)"), "title": .string(title),
        "url": .string("https://github.com/me/app/issues/\(number)"),
    ]
}

/// Linked work: an issue (none: a local Task), the session it opens, and its stage.
private func linked(
    _ number: Int?, _ title: String, session: SessionKey? = nil, stage: String? = nil, _ more: [String: JSON] = [:]
) -> JSON {
    var fields = more
    fields["title"] = .string(title)
    if let number, case .object(let named) = item(number, title) { fields.merge(named) { $1 } }
    if let session { fields["session"] = .integer(Int64(session)) }
    if let stage { fields["stage"] = .string(stage) }
    return .object(fields)
}

private let relations: JSON = [
    "current": ["item": item(514, "Add a context panel"), "pull_request": workPull],
    "branch": ["kind": "working", "name": "514-context", "target": "main"],
]

/// A session's widgets in states of their own. All of them together are beside `window/idle`'s conversation.
let widgetScreens: [Screen] = [
    work("tracked", "A Task in review", of: 46, relations),
    work("working", "Its agent runs on Ready work", of: 53, relations),
    work("canceled", "Canceled work", of: 48, relations),
    work(
        "blocked", "A Task that waits, and blocks: sessions running, asking, stopped, gone, and none", of: 45,
        [
            "current": [
                "item": item(514, "Add a context panel to every session"),
                "blocked_by": [
                    linked(500, "Keep the relations between every kind of work", session: 43, stage: "implementing"),
                    linked(501, "Read them", session: 49, stage: "planning"),
                    linked(nil, "Tidy up the importer", session: 51, stage: "ready"),
                    linked(498, "Upgrade the client"),
                ],
                "blocks": [
                    linked(530, "Show it on the phone"),
                    linked(531, "Its session was deleted meanwhile", session: 999, stage: "blocked"),
                    linked(nil, "A local Task whose session is gone", stage: "planning"),
                ],
            ],
            "branch": ["kind": "working", "name": "514-context", "target": "main"],
        ]),
    work(
        "epic", "An Epic's Tasks, and the items its session took up", of: 43,
        [
            "current": [
                "item": item(480, "Work relations"), "plan": "https://github.com/me/app/issues/480#issuecomment-1",
                "children": [
                    linked(
                        498, "Upgrade the client", stage: "shipped", ["progress": "done", "pull_request": workPull]),
                    linked(500, "Keep the relations", session: 43, stage: "implementing", ["progress": "open"]),
                    linked(502, "Drop it", session: 48, stage: "canceled", ["progress": "canceled"]),
                    linked(503, "Stopped, its work shipped", session: 51, stage: "shipped", ["progress": "done"]),
                    linked(530, "Show it on the phone", ["progress": "open"]),
                ],
            ],
            "history": [
                "tasks": 2, "pull_requests": 1,
                "items": [
                    linked(
                        470, "Before it", session: 47, stage: "shipped",
                        ["state": "finished", "changed_at": 1_793_000_000_000, "pull_requests": [workPull]]),
                    linked(480, "Work relations", stage: "implementing", ["state": "current"]),
                ],
            ],
        ]),
    work(
        "local", "A local Task: no reference or link", of: 44,
        [
            "current": ["item": ["title": "Tidy up the importer"]],
            "branch": ["kind": "working", "name": "20261229-tidy-up", "target": "main"],
        ]),
    work(
        "unpublished", "A Status the tracker doesn't have yet", of: 46, relations,
        problems: [["role": "tracker", "during": "write", "message": "#514 isn't on the Project board (me 2)"]]),
    environment("fine", "Every MCP server connected", ["github", "piton", "slack"].map(connected)),
    environment("failed", "One that failed", [failed("github"), connected("piton"), connected("slack")]),
    environment(
        "several", "Two that failed and a sign-in", [failed("github"), failed("linear"), connected("piton"), signIn]),
    environment("many", "More broken than fit", [failed("a"), failed("linear-dev"), failed("wakes-up"), signIn]),
    environment("names", "Long names", [failed("linear-dev"), signIn, failed("a-server-with-a-long-name")]),
    environment("off", "One turned off", [connected("github"), off, connected("piton")]),
    projectApps("ready", "A web app that runs", [projectApp("web", ["kind": "ready"], address)]),
    projectApps(
        "elsewhere", "The same on another device", [projectApp("web", ["kind": "ready"], address)], at: elsewhere),
    projectApps(
        "several", "One starting, one on the host, one stopped",
        [
            projectApp("web", ["kind": "starting"], address),
            projectApp("dev", ["kind": "ready"], ["host": true]),
            projectApp("a-storybook-with-a-long-name", ["kind": "stopped"]),
        ]),
    projectApps(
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
    projectApps(
        "failed", "One that failed",
        [
            projectApp(
                "web", ["kind": "failed", "step": "seed", "reason": "its command ended with exit code 7"],
                [
                    "output":
                        "[piton] seed: pnpm db:seed \"$PITON_SEED\"\nReading seeds/two-users.json\nerror: no such table: accounts in /Users/me/Projects/app/db.sqlite\n[piton] seed failed: its command ended with exit code 7"
                ])
        ]),
]
