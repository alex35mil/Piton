import PitonKit
import SwiftUI

/// The session's MCP servers in the Environment widget: its default form's rows for the broken ones, and its extended
/// form's chips for all of them over a box for each broken one. `act` asks the daemon; the context brings the result.
typealias McpServerAct = @MainActor (SessionContext.McpServer, McpServerAction) -> Void

enum McpServerSymbols {
    static let servers = "server.rack"
    static let problem = "exclamationmark.triangle"
}

extension McpServerAction {
    var title: String {
        switch self {
        case .reconnect: "Reconnect"
        case .signIn: "Sign In"
        case .turnOff: "Turn Off"
        case .turnOn: "Turn On"
        }
    }

    var symbol: String {
        switch self {
        case .reconnect: "arrow.clockwise"
        case .signIn: "person.badge.key"
        case .turnOff, .turnOn: "power"
        }
    }
}

/// The default form's rows: the broken servers, each with what fixes it. More than three are two rows and how many more
/// there are, so that line never stands for a single server, which would fit in its place. The widget's extended form,
/// a click away, says why.
struct McpProblemRows: View {
    let servers: [SessionContext.McpServer]
    let act: McpServerAct
    @Environment(\.theme) private var theme

    /// How many of `broken` servers get a row.
    static func rows(broken: Int) -> Int { broken <= 3 ? broken : 2 }

    var body: some View {
        let broken = servers.filter { $0.problem != nil }
        let shown = Self.rows(broken: broken.count)
        ForEach(broken.prefix(shown)) { server in
            if let problem = server.problem {
                PitonWidgetDivider()
                HStack(spacing: theme.space.s) {
                    HStack(spacing: theme.space.s + 2) {
                        Image(systemName: McpServerSymbols.problem)
                            .foregroundStyle(theme.warning.fg)
                            .frame(width: theme.typography.points(.body))
                            .accessibilityHidden(true)
                        // Its state is what the button fixes, in words in the tooltip: beside a name it rarely fits.
                        Text(server.name).font(theme.typography.content(.widget(.text))).foregroundStyle(theme.text)
                            .lineLimit(1).truncationMode(.middle)
                    }
                    .frame(maxWidth: .infinity, minHeight: theme.length("control.icon.size"), alignment: .leading)
                    .contentShape(Rectangle())
                    .pitonTooltip(tooltip(server, problem), tap: .containerTaps)
                    .accessibilityElement(children: .combine)
                    .accessibilityValue(problem.summary)
                    Button(problem.fix.title) { act(server, problem.fix) }
                        .buttonStyle(PitonButton(.ghost, size: .s))
                        .fixedSize()
                }
                .padding(.leading, theme.space.m)
                .padding(.trailing, theme.space.xs)
            }
        }
        if broken.count > shown {
            PitonWidgetDivider()
            Text("+ \(broken.count - shown) more")
                .font(theme.typography.data(.widget(.value)))
                .foregroundStyle(theme.dim)
                .padding(.horizontal, theme.space.m)
                .padding(.vertical, theme.space.s)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func tooltip(_ server: SessionContext.McpServer, _ problem: SessionContext.McpServer.Problem) -> String {
        ["\(server.name) \(problem.summary)", problem.details].compactMap { $0 }.joined(separator: "\n")
    }

}

/// The extended form's servers, under the widget's MCP row.
struct McpServerDetails: View {
    let servers: [SessionContext.McpServer]
    let act: McpServerAct
    @Environment(\.theme) private var theme

    var body: some View {
        PitonFlow(spacing: theme.space.xs + 2, lineSpacing: theme.space.xs + 2) {
            ForEach(servers) { McpServerChip(server: $0, act: act) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.leading, theme.space.m + theme.typography.points(.body) + theme.space.s + 2)
        .padding(.trailing, theme.space.m)
        .padding(.bottom, theme.space.s)
        ForEach(servers) { server in
            if let problem = server.problem {
                McpProblemBox(server: server, problem: problem, act: act)
            }
        }
    }
}

/// A server by name: a warning mark while it's broken, a dashed outline while it's off. A click opens its menu.
private struct McpServerChip: View {
    let server: SessionContext.McpServer
    let act: McpServerAct
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        PitonBadge(
            server.name, systemImage: server.problem == nil ? nil : McpServerSymbols.problem, lettering: .verbatim,
            form: server.state == .off ? .off : .filled, symbolTint: theme.warning.fg
        )
        .contentShape(Rectangle())
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
        }
        .onTapGesture(perform: open)
        .pointingCursor()
        .pitonTooltip(status, tap: .containerClicks)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(server.name): \(status)")
        .accessibilityAddTraits(.isButton)
        .accessibilityAction(.default, open)
    }

    private var status: String {
        switch server.state {
        case .opening: "Connecting…"
        case .connected(let tools): tools == 1 ? "1 tool" : "\(tools) tools"
        case .dropped: "Reconnects on the next call"
        case .off: "Off for this session"
        case .needsSignIn: "Needs sign-in"
        case .failed: "Can't connect"
        }
    }

    private func open() {
        actions.tooltip = nil
        let list = PitonMenuList(
            entries: entries, title: "\(server.name) · \(status)", search: .never, width: .actions,
            close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: frame, side: .below, content: AnyView(list))
    }

    private var entries: [MenuEntry] {
        let changes: [McpServerAction] =
            switch server.state {
            case .opening: [.turnOff]
            case .connected, .dropped, .needsSignIn, .failed: [server.problem?.fix ?? .reconnect, .turnOff]
            case .off: [.turnOn]
            }
        let entries = changes.map { action in
            MenuEntry(
                id: action.rawValue, title: action == .turnOff ? "Turn Off for This Session" : action.title,
                systemImage: action.symbol
            ) {
                actions.menu = nil
                act(server, action)
            }
        }
        guard let file = server.file else { return entries }
        return entries + [
            McpFileEntry(endpoint: actions.store.endpoint).entry(file) { actions.menu = nil }
        ]
    }
}

/// What a server's menu does with its `mcp.json`: the file is on the daemon's Mac, so only an app on that Mac opens it;
/// any other (a phone, a Mac that's a client of another) copies its path.
enum McpFileEntry: Equatable {
    case open, copyPath

    init(endpoint: Endpoint) {
        switch endpoint {
        case .local: self = .open
        case .remote: self = .copyPath
        }
    }

    @MainActor
    func entry(_ file: String, close: @escaping () -> Void) -> MenuEntry {
        switch self {
        case .open:
            MenuEntry(id: "file", title: "Open mcp.json", subtitle: file, systemImage: "doc.text") {
                close()
                LocalFile.open(file)
            }
        case .copyPath:
            MenuEntry(id: "file", title: "Copy File Path", subtitle: file, systemImage: "doc.on.doc") {
                close()
                Pasteboard.copy(file)
            }
        }
    }
}

/// Everything about one broken server in one box: its name and state, why, and what the user can do.
private struct McpProblemBox: View {
    let server: SessionContext.McpServer
    let problem: SessionContext.McpServer.Problem
    let act: McpServerAct
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: theme.space.s) {
                Image(systemName: McpServerSymbols.problem)
                    .foregroundStyle(theme.warning.fg)
                    .frame(width: theme.typography.points(.body))
                    .accessibilityHidden(true)
                Text(server.name).font(theme.typography.content(.widget(.text)).weight(.semibold))
                    .foregroundStyle(theme.text)
                    .lineLimit(1).truncationMode(.middle)
                Spacer(minLength: theme.space.s)
                Text(problem.summary).font(theme.typography.data(.widget(.value))).foregroundStyle(theme.warning.fg)
                    .fixedSize()
            }
            .padding(.vertical, theme.space.s)
            if let details = problem.details {
                Text(details)
                    .font(theme.typography.content(.widget(.note)))
                    .foregroundStyle(theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .pitonTooltip(problem.error)
                    .padding(.leading, theme.typography.points(.body) + theme.space.s)
                    .padding(.bottom, theme.space.s)
            }
        }
        .padding(.horizontal, theme.space.s + 2)
        .frame(maxWidth: .infinity, alignment: .leading)
        .safeAreaInset(edge: .bottom, spacing: 0) { buttons }
        .pitonShape(
            .m, fill: theme.color("field.raised.background"), border: theme.color("field.raised.border.color")
        )
        .padding(.horizontal, theme.space.s + 2)
        .padding(.bottom, theme.space.s)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(server.name), \(problem.summary)")
    }

    private var buttons: some View {
        VStack(spacing: 0) {
            PitonWidgetDivider()
            HStack(spacing: 0) {
                button(problem.fix, role: .accent)
                Rectangle().fill(theme.hairline).frame(width: theme.borderWidth)
                button(.turnOff, role: .quiet)
            }
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func button(_ action: McpServerAction, role: Role) -> some View {
        Button {
            act(server, action)
        } label: {
            Text(action.title).frame(maxWidth: .infinity, minHeight: Self.touch ? 28 : 0)
        }
        .buttonStyle(PitonButton(.ghost, role: role, size: .s))
        .padding(.vertical, theme.space.xs)
    }

    #if os(macOS)
        private static let touch = false
    #else
        private static let touch = true
    #endif
}
