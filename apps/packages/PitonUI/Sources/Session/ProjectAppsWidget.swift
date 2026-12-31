import PitonKit
import SwiftUI

extension ProjectAppAction {
    /// Beside the run it's about.
    var title: String {
        switch self {
        case .open: "Open"
        case .reset: "Reset to Seed"
        case .stop: "Stop"
        }
    }

    /// Among other actions, where it has to say which run it's about.
    func title(of run: ProjectApp) -> String {
        switch self {
        case .open: "Open \(run.name)"
        case .reset: "Reset \(run.name) to Seed"
        case .stop: "Stop \(run.name)"
        }
    }

    var symbol: String {
        switch self {
        case .open: "arrow.up.forward.app"
        case .reset: "arrow.counterclockwise"
        case .stop: "stop.fill"
        }
    }
}

extension ProjectAppState {
    var title: String {
        switch self {
        case .preparing: "Preparing"
        case .seeding: "Seeding"
        case .starting: "Starting"
        case .ready: "Ready"
        case .reloading: "Reloading"
        case .resetting: "Resetting"
        case .stopping: "Stopping"
        case .stopped: "Stopped"
        case .failed: "Failed"
        }
    }

    var role: Role {
        switch self {
        case .preparing, .seeding, .starting, .reloading, .resetting: .accent
        case .ready: .success
        case .stopping, .stopped: .quiet
        case .failed: .danger
        }
    }
}

extension ProjectAppUpdate {
    /// What the user reads, with when it was: two saves of one view would look the same.
    var text: String? {
        let time = Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .omitted, time: .standard)
        return switch outcome {
        case .reloaded(let views): "Reloaded \(views.formatted(.list(type: .and))) at \(time)"
        case .relaunched(let because): "Relaunched at \(time): \(because)"
        case .kept(let because): "Not updated at \(time): \(because)"
        case .unchanged: nil
        }
    }

    /// Whether the app isn't what the code says.
    var isBehind: Bool {
        switch outcome {
        case .kept: true
        case .reloaded, .relaunched, .unchanged: false
        }
    }
}

extension ActionHandler {
    /// Does something to one of `session`'s project apps; the context line brings the result.
    func act(_ action: ProjectAppAction, on run: ProjectApp, of session: SessionKey) {
        let failure =
            switch action {
            case .open: "\(run.name) didn't open"
            case .reset: "\(run.name) didn't reset"
            case .stop: "\(run.name) didn't stop"
            }
        self.run(failure) { [store] in try await store.projectApp(session, run.name, action) }
    }
}

/// The project's apps the session runs: each with its state, where it is, and what the user can do to it now. A failed one
/// says why, over the last lines it printed. The same actions are in the session's menu, for the keyboard.
struct ProjectAppsWidget: View {
    let runs: [ProjectApp]
    let endpoint: Endpoint
    let act: @MainActor (ProjectApp, ProjectAppAction) -> Void

    var body: some View {
        PitonWidget(title: SessionWidget.apps.title) {
            ForEach(runs) { run in
                if run.id != runs.first?.id { PitonWidgetDivider() }
                ProjectAppRows(run: run, actions: run.actions(from: endpoint)) { act(run, $0) }
            }
        }
    }
}

private struct ProjectAppRows: View {
    let run: ProjectApp
    let actions: [ProjectAppAction]
    let act: @MainActor (ProjectAppAction) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        PitonWidgetRow(run.name, symbol: .system("play.rectangle")) {
            HStack(spacing: theme.space.xs + 2) {
                if run.host {
                    Image(systemName: "exclamationmark.shield")
                        .font(theme.typography.content(.widget(.note)))
                        .foregroundStyle(theme.warning.fg)
                        .pitonTooltip("Runs outside the sandbox")
                        .accessibilityLabel("Runs outside the sandbox")
                }
                PitonChip(run.state.title, role: run.state.role)
            }
        }
        details
        if !actions.isEmpty { buttons }
    }

    @ViewBuilder
    private var details: some View {
        switch run.state {
        case .ready, .reloading, .resetting:
            if let address = run.address { line(address, font: theme.typography.data(.widget(.value))) }
            if let update = run.update, let text = update.text {
                line(
                    text, font: theme.typography.content(.widget(.note)),
                    color: update.isBehind ? theme.warning.fg : theme.secondary
                )
                // The agent reads the rest.
                .lineLimit(5)
            }
        case .failed(let step, let reason):
            line("\(step.rawValue.capitalized): \(reason)", font: theme.typography.content(.widget(.note)))
            if let output = run.output {
                // The end says why; the agent reads the rest.
                Text(output.split(separator: "\n").suffix(6).joined(separator: "\n"))
                    .font(theme.typography.data(.widget(.note)))
                    .foregroundStyle(theme.secondary)
                    .lineLimit(12)
                    .textSelection(.enabled)
                    .padding(theme.space.s)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .pitonShape(
                        .m, fill: theme.color("field.raised.background"),
                        border: theme.color("field.raised.border.color")
                    )
                    .padding(.horizontal, theme.space.s + 2)
                    .padding(.bottom, theme.space.s)
            }
        case .preparing, .seeding, .starting, .stopping, .stopped: EmptyView()
        }
    }

    /// Under the run's name, lined up with it.
    private func line(_ text: String, font: Font, color: Color? = nil) -> some View {
        Text(text)
            .font(font)
            .foregroundStyle(color ?? theme.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, theme.space.m + theme.typography.points(.body) + theme.space.s + 2)
            .padding(.trailing, theme.space.m)
            .padding(.bottom, theme.space.s)
    }

    private var buttons: some View {
        HStack(spacing: theme.space.xs) {
            ForEach(actions, id: \.self) { action in
                Button(action.title) { act(action) }
                    .buttonStyle(PitonButton(.ghost, role: action == .open ? .accent : .quiet, size: .s))
                    .fixedSize()
                    .accessibilityLabel(action.title(of: run))
            }
        }
        // The first button's text, not its hit room, lines up with the name.
        .padding(
            .leading,
            theme.space.m + theme.typography.points(.body) + theme.space.s + 2
                - theme.length("control.small.padding.horizontal")
        )
        .padding(.trailing, theme.space.m)
        .padding(.bottom, theme.space.xs)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
