import Foundation
import Testing

@testable import PitonKit

/// The daemon's `context` lines (`Fixtures/context.json`, written by its tests): a full context and an empty one.
@Test func decodesTheDaemonsContextLines() throws {
    let url = try #require(Bundle.module.url(forResource: "context.json", withExtension: nil, subdirectory: "Fixtures"))
    let lines = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [Any] ?? []
    let decoded = try lines.map { line in
        try JSONDecoder().decode(Incoming.self, from: JSONSerialization.data(withJSONObject: line))
    }
    guard case .context(let full) = decoded[0], case .context(let empty) = decoded[1] else {
        Issue.record("not context lines")
        return
    }
    #expect(full.session == 7)
    let context = full.context
    let current = context.work?.current
    #expect(current?.item.reference == "#514")
    #expect(current?.blockedBy.map(\.reference) == ["#500"])
    #expect(current?.blockedBy.first?.session == 9 && current?.blockedBy.first?.stage == .implementing)
    #expect(current?.blocks.map(\.reference) == [nil, "#530"], "a local Task has none")
    #expect(current?.children.first?.work.stage == .shipped)
    #expect(current?.pullRequest == nil, "grouped PRs only appear in History")
    #expect(current?.children.map(\.progress) == [.done, .open])
    #expect(current?.children.first?.pullRequest?.state == .merged, "a child carries its latest PR")
    #expect(context.work?.branch == .working(name: "514-context", target: "main"))
    #expect(
        context.work?.history?.items.map(\.state) == [
            .finished(changedAt: 1_793_000_000_000), .open, .current,
        ])
    #expect(context.work?.history?.items.map(\.work.stage) == [.shipped, .ready, .implementing])
    #expect(context.work?.history?.items.first?.pullRequests.map(\.number) == [501], "an item carries its PRs")
    #expect(context.work?.history?.items.last?.pullRequests.map(\.number) == [560, 563])
    #expect(context.work?.history?.items.last?.pullRequests.last?.checks == .passing)
    #expect(context.work?.history.map { [$0.tasks, $0.pullRequests] } == [3, 3])
    #expect(context.diff?.added == 412)
    #expect(context.diff?.listed.first?.path == "src/a.rs")
    #expect(context.context?.percent == 41.2)
    #expect(context.context?.zone == .normal, "the host's zone, decoded")
    #expect(context.limits?.fiveHour == .reset(at: 1_793_359_800))
    #expect(context.limits?.weekly == .used(percent: 81, resetsAt: 1_793_588_400, zone: .warning))
    #expect(context.limits?.scope != nil)
    #expect(context.environment.runtime == .sandbox(profile: "standard", presets: ["swift", "rust"]))
    #expect(
        context.environment.clients == [
            .app(device: "mac", name: "Studio"), .app(device: "iphone", name: nil), .attached,
        ])
    #expect(context.environment.fnox == .on(secrets: ["CLAUDE_CODE_OAUTH_TOKEN"]))
    let mcp = context.environment.mcp
    #expect(mcp.map(\.name) == ["github", "linear", "notes", "piton", "radius", "sentry", "slack"])
    #expect(mcp[0].problem?.details == "The server didn't answer within 60 seconds. Piton keeps trying.")
    #expect(mcp[0].problem?.fix == .reconnect && mcp[0].file != nil)
    #expect(mcp[3].state == .connected(tools: 7) && mcp[3].problem == nil)
    #expect(mcp[4].problem?.fix == .reconnect, "a provider's login isn't the apps' to start")
    #expect(mcp[6].problem?.fix == .signIn)
    let count = McpServerCount(mcp)
    #expect(count.short == "2/6")
    #expect(count.long == "2 of 6 connected, 1 off")
    #expect(
        mcp.byState == """
            Connected: piton, sentry
            Connecting: linear
            Can't connect: github
            Needs sign-in: radius, slack
            Off: notes
            """)
    #expect([mcp[3]].byState == "Connected: piton", "no line for a state without servers")
    #expect(McpServerCount([mcp[3], mcp[2]]).long == "1 connected, 1 off")
    #expect(context.problems.first?.role == "forge")
    #expect(context.projectApps.map(\.name) == ["web", "dev"])
    let (web, dev) = (context.projectApps[0], context.projectApps[1])
    #expect(web.update?.outcome == .reloaded(views: ["Card", "Row"]) && dev.update == nil)
    #expect(web.state == .ready && web.address == "http://localhost:5173" && !web.host)
    #expect(dev.state == .failed(step: .start, reason: "its command ended with exit code 1") && dev.output != nil)
    let phone = Endpoint.remote(url: try #require(URL(string: "ws://mac:7357")))
    #expect(web.actions(from: phone) == [.reset, .stop], "what opens is on the Mac, not on the phone")
    #expect(dev.actions(from: phone) == [], "nothing of it runs")
    #expect(empty.context.projectApps.isEmpty)
    #expect(empty.context.work == nil && empty.context.limits == nil && empty.context.problems.isEmpty)
    #expect(empty.context.environment.runtime == .host)
}

/// A session's context with only `work` and `diff` set, as the daemon sends it.
private func context(work: JSON = .null, diff: JSON = .null) throws -> SessionContext {
    try JSON.object([
        "work": work, "diff": diff,
        "environment": .object([
            "runtime": .object(["kind": .string("host")]), "clients": .array([]),
            "fnox": .object(["state": .string("off")]), "mcp": .array([]),
        ]),
    ]).decode(SessionContext.self)
}

/// A Work slice: the current item (with its plan, inline PR, and children), its branch row, and History.
private func work(
    plan: JSON = .null, inline: JSON = .null, children: [String] = [], current: Bool = true, history: Bool = false
) -> JSON {
    .object([
        "current": current
            ? .object([
                "item": .object(["title": .string("Fix it")]), "plan": plan, "pull_request": inline,
                "children": .array(
                    children.map { .object(["title": .string("Child"), "progress": .string($0)]) }),
            ]) : .null,
        "branch": .object(["kind": .string("base"), "name": .string("main")]),
        "history": history
            ? .object([
                "items": .array([
                    .object(["title": .string("First"), "state": .string("open")]),
                    .object(["title": .string("Fix it"), "state": .string("current")]),
                ]),
                "tasks": .integer(2), "pull_requests": .integer(0),
            ]) : .null,
    ])
}

private func pull(_ number: Int, state: String?, checks: String? = nil) -> JSON {
    .object([
        "number": .integer(Int64(number)), "url": .string("https://example.com/\(number)"),
        "state": state.map(JSON.string) ?? .null, "checks": checks.map(JSON.string) ?? .null,
    ])
}

private func diff(listed: Int, files: Int, uncommitted: Int = 0, ahead: Int = 0, behind: Int = 0) -> JSON {
    .object([
        "base": .string("main"), "added": .integer(1), "removed": .integer(0), "files": .integer(Int64(files)),
        "uncommitted": .integer(Int64(uncommitted)), "ahead": .integer(Int64(ahead)),
        "behind": .integer(Int64(behind)),
        "listed": .array(
            (0..<listed).map { .object(["path": .string("f\($0)"), "added": .integer(1), "removed": .integer(0)]) }),
    ])
}

@Test func aWidgetExtendsOnlyWhenItsExtendedFormShowsMore() throws {
    let bare = try context(work: work(inline: pull(1, state: "open")), diff: diff(listed: 0, files: 0))
    #expect(!SessionWidget.work.extends(in: bare), "one PR without checks, no plan: nothing more")
    #expect(!SessionWidget.diff.extends(in: bare), "no files, no footer: nothing more")
    #expect(!SessionWidget.limits.extends(in: bare), "Limits has no extended form")
    #expect(
        SessionWidget.context.extends(in: bare) && SessionWidget.environment.extends(in: bare), "always another form")
    #expect(!SessionWidget.work.extends(in: try context()), "no work at all")

    #expect(SessionWidget.work.extends(in: try context(work: work(plan: .string("https://example.com/plan")))))
    #expect(SessionWidget.work.extends(in: try context(work: work(inline: pull(1, state: "open", checks: "passing")))))
    let mixed = try context(work: work(children: ["open", "done", "canceled"]))
    #expect(SessionWidget.work.extends(in: mixed), "Tasks expands to all children")
    #expect(SessionWidget.work.extends(in: try context(work: work(children: ["open"]))), "even one open child")
    #expect(SessionWidget.work.extends(in: try context(work: work(history: true))), "History's every item")
    #expect(!SessionWidget.work.extends(in: try context(work: work(current: false))), "only the branch row")

    #expect(SessionWidget.diff.extends(in: try context(diff: diff(listed: 2, files: 2))), "its files")
    #expect(SessionWidget.diff.extends(in: try context(diff: diff(listed: 0, files: 0, uncommitted: 1))), "its footer")
    #expect(SessionWidget.diff.extends(in: try context(diff: diff(listed: 0, files: 0, ahead: 2))), "commits ahead")
}
