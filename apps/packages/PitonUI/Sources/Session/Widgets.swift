import PitonKit
import SwiftUI

/// The session's widgets, one view each. Each takes its slice of the session's context and whether it's extended;
/// `SessionWidgetsView` orders them and hides the ones with nothing to show.

/// The current item, what blocks it, and its inline PR, then the branch, Tasks and finally History. Extended adds the plan,
/// checks and the rows under each summary.
struct WorkWidget: View {
    let work: SessionContext.Work
    let checkedAt: UInt64?
    /// Failed tracker or forge reads (the live facts shown are the last good ones), and a Status that couldn't be written. A warning mark in the header says so.
    let problems: [SessionContext.Problem]
    @Binding var extended: Bool
    /// Whether extending shows more (`SessionWidget.extends(in:)`): the header's switch shows only then.
    let extends: Bool
    @Environment(\.theme) private var theme
    @Environment(\.statusLabels) private var labels

    var body: some View {
        PitonWidget(
            title: "Work", note: checkedAt.map { PitonWidgetNote(updated: date($0)) }, problem: problem,
            extended: extends ? $extended : nil
        ) {
            if let current = work.current {
                currentRows(current)
            }
            if let branch = work.branch {
                if work.current != nil { PitonWidgetDivider() }
                switch branch {
                case .working(let name, let target):
                    PitonWidgetRow(.flow(from: name, to: target), symbol: .work(.branch))
                case .base(let name):
                    PitonWidgetRow(.named("Base", name: name), symbol: .work(.branch))
                }
            }
            if let children = work.current?.children, !children.isEmpty {
                PitonWidgetDivider()
                PitonWidgetRow("Tasks", symbol: .work(.tasks)) {
                    Text(doneLabel(children)).font(theme.typography.data(.widget(.value))).monospacedDigit()
                        .foregroundStyle(theme.secondary)
                }
                if extended {
                    ForEach(Array(children.enumerated()), id: \.offset) { _, child in
                        childRow(child)
                    }
                }
            }
            if let history = work.history {
                WorkHistoryRows(history: history, extended: extended)
            }
        }
    }

    @ViewBuilder
    private func currentRows(_ current: SessionContext.CurrentItem) -> some View {
        PitonWidgetRow(
            current.item.reference ?? current.item.title,
            detail: current.item.reference == nil ? nil : current.item.title,
            symbol: .work(.current), link: current.item.url
        ) {
            if let status = current.item.status { PitonChip(status, role: .accent) }
        }
        if let stage = current.item.stage {
            PitonWidgetDivider()
            PitonWidgetRow("Stage", symbol: .work(.stage)) { PitonChip(labels.word(stage)) }
        }
        if !current.blockedBy.isEmpty {
            PitonWidgetDivider()
            PitonWidgetRow("Blocked by", symbol: .work(.blocked))
            ForEach(Array(current.blockedBy.enumerated()), id: \.offset) { _, blocker in
                PitonWidgetRow(
                    blocker.reference ?? blocker.title, detail: blocker.reference == nil ? nil : blocker.title,
                    link: blocker.url, indent: true)
            }
        }
        if extended, let plan = current.plan {
            PitonWidgetDivider()
            PitonWidgetRow("Plan", symbol: .work(.plan), link: plan) {
                Text("↗").font(theme.typography.content(.widget(.text))).foregroundStyle(theme.text)
            }
        }
        if let pull = current.pullRequest {
            PitonWidgetDivider()
            WorkPullRow(pull: pull, placement: .inline(extended: extended))
        }
    }

    /// How many are done of all, canceled ones left out of both: `3/5 done`.
    private func doneLabel(_ children: [SessionContext.WorkChild]) -> String {
        let counted = children.filter { child in
            switch child.progress {
            case .open, .done: true
            case .canceled: false
            }
        }
        let done = counted.filter { child in
            switch child.progress {
            case .done: true
            case .open, .canceled: false
            }
        }
        return "\(done.count)/\(counted.count) done"
    }

    /// A child: its reference and title, its PR in the detail (`#570 merged`), its Status as a chip.
    private func childRow(_ child: SessionContext.WorkChild) -> some View {
        let pull = child.pullRequest.map { pull in
            ["#\(pull.number)", pull.state.map { $0.label.lowercased() }].compactMap { $0 }.joined(separator: " ")
        }
        let detail = [child.reference == nil ? nil : child.title, pull].compactMap { $0 }.joined(separator: " · ")
        return PitonWidgetRow(
            child.reference ?? child.title, detail: detail.isEmpty ? nil : detail, link: child.url, indent: true
        ) {
            if let status = child.status { PitonChip(status) }
        }
    }

    /// What failed, said for a tooltip: each role's message, and, when a read did, that what's shown is the last good one.
    private var problem: String? {
        guard !problems.isEmpty else { return nil }
        let lines = problems.map { problem in
            let role =
                switch problem.role {
                case "tracker": "The tracker"
                case "forge": "The forge"
                default: problem.role
                }
            return switch problem.during {
            case .read: "\(role) couldn't be read: \(problem.message)"
            case .write: "\(role) doesn't have the new Status yet: \(problem.message)"
            }
        }
        let unread = problems.contains { $0.during == .read }
        return (lines + (unread ? ["Status and pull requests are as of the last read that worked."] : []))
            .joined(separator: "\n")
    }

    private func date(_ ms: UInt64) -> Date {
        Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
    }
}

/// A pull request beside the current item or nested under its issue in expanded History.
struct WorkPullRow: View {
    enum Placement {
        case inline(extended: Bool)
        case history
    }

    let pull: SessionContext.PullRequest
    let placement: Placement

    var body: some View {
        let (detail, indent): (String?, Bool) =
            switch placement {
            case .inline(let extended): (extended ? pull.checks.map(checks) : nil, false)
            case .history: (pull.checks.map(checks), true)
            }
        PitonWidgetRow(
            "#\(pull.number)", detail: detail, symbol: .work(.pullRequest), link: pull.url, indent: indent
        ) {
            if let state = pull.state { PitonChip(state.label, role: state.role) }
        }
    }

    private func checks(_ checks: SessionContext.Checks) -> String {
        switch checks {
        case .passing: "checks passing"
        case .failing: "checks failing"
        case .pending: "checks running"
        }
    }
}

extension SessionContext.PullState {
    var label: String {
        switch self {
        case .open: "Open"
        case .draft: "Draft"
        case .merged: "Merged"
        case .closed: "Closed"
        }
    }

    var role: Role {
        switch self {
        case .open: .success
        case .draft, .closed: .quiet
        case .merged: .info
        }
    }
}

/// The total diff against the base (the Work widget's branch row names it, right above); extended, the biggest files and
/// how many are uncommitted.
struct DiffWidget: View {
    let diff: SessionContext.Diff
    @Binding var extended: Bool
    /// Whether extending shows more (`SessionWidget.extends(in:)`): the header's switch shows only then.
    let extends: Bool
    @Environment(\.theme) private var theme

    var body: some View {
        PitonWidget(title: "Diff", extended: extends ? $extended : nil) {
            HStack(alignment: .firstTextBaseline, spacing: theme.space.m) {
                Text("+\(diff.added)").foregroundStyle(theme.success.fg)
                Text("−\(diff.removed)").foregroundStyle(theme.danger.fg)
                Spacer(minLength: theme.space.s)
                Text(diff.files == 1 ? "1 file" : "\(diff.files) files")
                    .font(theme.typography.data(.widget(.value)))
                    .foregroundStyle(theme.dim)
            }
            .font(theme.typography.data(.widget(.figure)).weight(.semibold))
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            if extended {
                PitonWidgetDivider()
                VStack(alignment: .leading, spacing: theme.space.xs) {
                    ForEach(diff.listed) { file in
                        HStack(spacing: theme.space.s) {
                            Text(file.path).lineLimit(1).truncationMode(.head).tooltipWhenCut(file.path)
                            Spacer(minLength: theme.space.s)
                            Text("+\(file.added)").foregroundStyle(theme.success.fg)
                            Text("−\(file.removed)").foregroundStyle(theme.danger.fg)
                        }
                    }
                    let more = diff.files - UInt64(diff.listed.count)
                    let footer = [
                        more > 0 ? "+ \(more) more" : nil,
                        diff.uncommitted > 0 ? "\(diff.uncommitted) uncommitted" : nil,
                        diff.ahead > 0 || diff.behind > 0 ? "↑\(diff.ahead) ↓\(diff.behind)" : nil,
                    ].compactMap { $0 }
                    if !footer.isEmpty {
                        Text(footer.joined(separator: " · ")).foregroundStyle(theme.dim)
                    }
                }
                .font(theme.typography.data(.widget(.value)))
                .foregroundStyle(theme.secondary)
                .padding(.horizontal, theme.space.m)
                .padding(.vertical, theme.space.s)
            }
        }
    }
}

/// The context window's use; extended, the session's tokens, cost, and tool calls.
struct ContextWidget: View {
    let usage: SessionContext.ContextUse
    @Binding var extended: Bool
    @Environment(\.theme) private var theme

    var body: some View {
        PitonWidget(title: "Context", extended: $extended) {
            PitonMeter(
                label: "Window", value: windowValue, fraction: usage.percent.map { $0 / 100 },
                zone: usage.zone ?? .normal)
            if extended {
                PitonWidgetDivider()
                HStack(spacing: 0) {
                    stat(TokenCount.text(usage.totalTokens), "tokens")
                    stat(Self.dollars(usage.cost), "cost")
                    stat("\(usage.toolCalls)", "tool calls")
                }
            }
        }
    }

    private var windowValue: String {
        let window = TokenCount.text(usage.window)
        switch (usage.tokens, usage.percent) {
        case (let tokens?, let percent?): return "\(TokenCount.text(tokens)) / \(window) · \(Int(percent.rounded()))%"
        case (nil, _), (_, nil): return "— / \(window)"
        }
    }

    private func stat(_ value: String, _ label: String) -> some View {
        // The label first, as the widget's other labels read (the header, the meters'): what it is, then the number.
        VStack(alignment: .leading, spacing: 2) {
            Text(label).font(theme.typography.content(.widget(.note))).foregroundStyle(theme.dim)
            Text(value).font(theme.typography.data(.widget(.figure)).weight(.semibold)).foregroundStyle(theme.text)
                .lineLimit(1).minimumScaleFactor(0.7)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }

    /// pi's cost, in US dollars: `$104.53`, the symbol leading and a point for decimals whatever the device's region
    /// (the region's own format put `104,53 US$` on two lines).
    static func dollars(_ amount: Double) -> String {
        amount.formatted(.currency(code: "USD").locale(Locale(identifier: "en_US")))
    }
}

/// The account's 5-hour and weekly limits, with when the report came and, with more than one account, whose.
struct LimitsWidget: View {
    let limits: SessionContext.LimitsUse

    var body: some View {
        PitonWidget(title: "Limits", note: PitonWidgetNote(label: limits.scope, updated: reported)) {
            TimelineView(.periodic(from: .now, by: 60)) { context in
                VStack(spacing: 0) {
                    if let window = limits.fiveHour { meter("5-hour", window, now: context.date) }
                    if limits.fiveHour != nil, limits.weekly != nil { PitonWidgetDivider() }
                    if let window = limits.weekly { meter("Weekly", window, now: context.date) }
                }
                .opacity(stale(context.date) ? 0.55 : 1)
            }
        }
    }

    private var reported: Date { Date(timeIntervalSince1970: TimeInterval(limits.at) / 1000) }

    /// Older than 15 minutes: dimmed, so an old number doesn't read as current.
    private func stale(_ now: Date) -> Bool {
        now.timeIntervalSince1970 * 1000 - Double(limits.at) > 15 * 60 * 1000
    }

    @ViewBuilder
    private func meter(_ label: String, _ window: SessionContext.Window, now: Date) -> some View {
        switch window {
        case .used(let percent, let resetsAt, let zone):
            PitonMeter(
                label: label, value: ["\(percent)%", resetsAt.map(resets)].compactMap { $0 }.joined(separator: " · "),
                fraction: Double(percent) / 100, zone: zone)
        case .reset(let at):
            PitonMeter(label: label, value: "reset at \(time(at))", fraction: 0)
        }
    }

    private func resets(_ seconds: UInt64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(seconds))
        return Calendar.current.isDateInToday(date)
            ? date.formatted(date: .omitted, time: .shortened) : date.formatted(.dateTime.weekday(.abbreviated))
    }

    private func time(_ seconds: UInt64) -> String {
        Date(timeIntervalSince1970: TimeInterval(seconds)).formatted(date: .omitted, time: .shortened)
    }
}

/// Sandbox or host, the clients, and fnox: three tags with their details on hover; extended, one row each.
struct EnvironmentWidget: View {
    let environment: SessionContext.Environment
    /// Does something to one of the session's MCP servers.
    let act: McpServerAct
    @Binding var extended: Bool
    @Environment(\.theme) private var theme

    struct Tag: Identifiable {
        let id: String
        let symbol: String
        let title: String
        let details: String
        let tint: Color?
    }

    var body: some View {
        PitonWidget(title: "Environment", problem: problem, extended: $extended) {
            if extended {
                // One fact per row, named, its value on the right; its items (presets, clients, secrets) as a cloud of
                // badges under it, lined up with its label, so they read apart from the facts' names. Hairlines only
                // between facts. The MCP servers come right after where it runs: they're what may need the user.
                row(runtime)
                if !environment.mcp.isEmpty {
                    PitonWidgetDivider()
                    PitonWidgetRow("MCP servers", symbol: .system(McpServerSymbols.servers)) {
                        Text(McpServerCount(environment.mcp).long)
                            .font(theme.typography.data(.widget(.value)))
                            .foregroundStyle(problem == nil ? theme.dim : theme.warning.fg)
                            .lineLimit(1)
                    }
                    McpServerDetails(servers: environment.mcp, act: act)
                }
                PitonWidgetDivider()
                row(clients)
                PitonWidgetDivider()
                row(proxy)
            } else {
                PitonTags(
                    tags: tags, symbol: \.symbol, title: \.title, details: \.details, tint: \.tint)
                McpProblemRows(servers: environment.mcp, act: act)
            }
        }
    }

    /// The broken MCP servers, for the header's warning mark.
    private var problem: String? {
        let broken = environment.mcp.compactMap { server in
            server.problem.map { "MCP server \(server.name) \($0.summary)" }
        }
        return broken.isEmpty ? nil : broken.joined(separator: "\n")
    }

    /// One fact of the extended form: its row (symbol, name, value) and its items.
    struct Group {
        let symbol: String
        let label: String
        let value: String
        var tint: Color?
        var items: [Item] = []
    }

    /// An item under a fact, as a badge: a preset, a client (its kind's symbol, the kind in its tooltip), a secret.
    struct Item {
        let text: String
        var symbol: String?
        var details: String?
    }

    @ViewBuilder
    private func row(_ group: Group) -> some View {
        PitonWidgetRow(group.label, symbol: .system(group.symbol)) {
            Text(group.value)
                .font(theme.typography.data(.widget(.value)))
                .foregroundStyle(group.tint ?? theme.dim)
                .lineLimit(1)
        }
        if !group.items.isEmpty {
            PitonFlow(spacing: theme.space.xs + 2, lineSpacing: theme.space.xs + 2) {
                ForEach(Array(group.items.enumerated()), id: \.offset) { _, item in
                    PitonBadge(item.text, systemImage: item.symbol, lettering: .verbatim)
                        .pitonTooltip(item.details)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, theme.space.m + theme.typography.points(.body) + theme.space.s + 2)
            .padding(.trailing, theme.space.m)
            .padding(.bottom, theme.space.s)
        }
    }

    /// Where it runs, and with what presets.
    private var runtime: Group {
        switch environment.runtime {
        case .host:
            Group(
                symbol: "exclamationmark.shield", label: "Host", value: "outside the sandbox", tint: theme.warning.fg)
        case .sandbox(let profile, let presets):
            Group(
                symbol: "checkmark.shield", label: "Sandbox", value: "\(profile) profile",
                items: presets.map { Item(text: $0) })
        }
    }

    /// The clients, by name.
    private var clients: Group {
        Group(
            symbol: "macbook.and.iphone", label: "Clients",
            value: environment.clients.isEmpty ? "none" : "\(environment.clients.count)",
            items: environment.clients.map { Item(text: $0.label, symbol: $0.symbol, details: $0.kindLabel) })
    }

    /// The credential proxy, with its secrets.
    private var proxy: Group {
        switch environment.fnox {
        case .off: Group(symbol: "key", label: "Credential proxy", value: "off")
        case .on(let secrets):
            Group(
                symbol: "key.fill", label: "Credential proxy", value: "fnox", items: secrets.map { Item(text: $0) })
        }
    }

    private var tags: [Tag] {
        let runtime: Tag =
            switch environment.runtime {
            case .host:
                Tag(
                    id: "runtime", symbol: "exclamationmark.shield", title: "Host", details: "Runs outside the sandbox",
                    tint: theme.warning.fg)
            case .sandbox(let profile, let presets):
                Tag(
                    id: "runtime", symbol: "checkmark.shield", title: "Sandbox",
                    details: (["profile: \(profile)"]
                        + (presets.isEmpty ? [] : ["presets: \(presets.joined(separator: ", "))"]))
                        .joined(separator: "\n"),
                    tint: nil)
            }
        let clients = Tag(
            id: "clients", symbol: "macbook.and.iphone", title: "\(environment.clients.count)",
            details: environment.clients.isEmpty
                ? "No clients" : environment.clients.map(\.label).joined(separator: "\n"),
            tint: nil)
        let fnox: Tag =
            switch environment.fnox {
            case .off:
                Tag(id: "fnox", symbol: "key", title: "fnox off", details: "No credential proxy", tint: theme.dim)
            case .on(let secrets):
                Tag(
                    id: "fnox", symbol: "key.fill", title: "fnox",
                    details: secrets.isEmpty ? "Credential proxy on" : secrets.joined(separator: "\n"), tint: nil)
            }
        guard !environment.mcp.isEmpty else { return [runtime, clients, fnox] }
        let count = McpServerCount(environment.mcp)
        let mcp = Tag(
            id: "mcp", symbol: McpServerSymbols.servers, title: count.short,
            details: "MCP servers\n\(environment.mcp.byState)",
            tint: problem == nil ? nil : theme.warning.fg)
        return [runtime, mcp, clients, fnox]
    }
}

extension SessionContext.ClientKind {
    /// The client by name: the device's own name when it sent one, else its kind.
    var label: String {
        switch self {
        case .app(_, let name?): name
        case .app, .attached: kindLabel
        }
    }

    /// Its kind's symbol, on its badge.
    var symbol: String {
        switch self {
        case .app(let device, _):
            switch device {
            case "iphone": "iphone"
            case "ipad": "ipad"
            default: "laptopcomputer"
            }
        case .attached: "terminal"
        }
    }

    /// What kind of client it is.
    var kindLabel: String {
        switch self {
        case .app(let device, _):
            switch device {
            case "mac": "Mac"
            case "iphone": "iPhone"
            case "ipad": "iPad"
            default: device
            }
        case .attached: "Neovim or terminal"
        }
    }
}
