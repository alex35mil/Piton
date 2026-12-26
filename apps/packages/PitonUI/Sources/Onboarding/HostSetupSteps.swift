#if os(macOS)
    import PitonKit
    import SwiftUI

    /// A host's setup steps as rows: onboarding's, and the role dialog's. Everyone sees them on first launch, so a step
    /// that's done is only its name, and one that isn't says what's wrong, with the fix this app can do. The details
    /// (where each tool is, the files) are `piton setup check`'s, in a terminal.
    struct HostSetupSteps: View {
        enum Shown {
            /// Every step, done or not.
            case all
            /// The steps not done, and how many are.
            case left
        }

        let setup: HostSetup
        let shown: Shown
        let fix: (SetupStepReport) -> Void
        @Environment(\.theme) private var theme

        var body: some View {
            switch setup.state {
            case .notChecked:
                checking(previous: nil)
            case .checking(let previous):
                checking(previous: previous)
            case .failed(let reason):
                ZStack(alignment: .top) {
                    space(for: nil)
                    PitonBanner(Self.short(reason), role: .danger, style: .row)
                }
            case .checked(let report):
                steps(report)
            case .fixing(let report, let step):
                steps(report, fixing: step)
            case .notFixed(let report, let step, let reason):
                steps(report, notFixed: (step, reason))
            }
        }

        /// The spinner in the middle of the room the steps take, so nothing around them moves while they're away.
        private func checking(previous: SetupReport?) -> some View {
            space(for: previous)
                .frame(maxWidth: .infinity, minHeight: theme.space.xxl * 2)
                .overlay {
                    VStack(spacing: theme.space.s) {
                        PitonSpinner(.header, tone: .accent, label: "Checking")
                        Text("Checking this Mac…")
                            .font(theme.typography.content(.settings(.detail)))
                            .foregroundStyle(theme.secondary)
                    }
                }
        }

        /// The room `report`'s steps take, empty. Before the first report, the room every step takes when it's done;
        /// where only what's left shows, none.
        @ViewBuilder private func space(for report: SetupReport?) -> some View {
            Group {
                switch (report, shown) {
                case (let report?, _):
                    steps(report)
                case (nil, .all):
                    PitonSection {
                        ForEach([SetupStep.prerequisites, .configuration, .cli, .daemon], id: \.self) {
                            PitonSettingRow($0.title, symbol: .system("checkmark.circle"))
                        }
                        PitonSettingRow(
                            SetupStep.remoteAccess.title, description: "Clients connect to this Mac",
                            symbol: .system("checkmark.circle"))
                    }
                case (nil, .left):
                    Color.clear.frame(height: 0)
                }
            }
            .hidden()
        }

        private func steps(
            _ report: SetupReport, fixing: SetupStep? = nil, notFixed: (step: SetupStep, reason: String)? = nil
        ) -> some View {
            PitonSection {
                ForEach(listed(report)) { step in
                    PitonSettingRow(
                        step.step.title, description: Self.detail(step), symbol: .system(Self.symbol(step)),
                        notes: notes(step)
                            + (notFixed?.step == step.step ? [.warning(Self.short(notFixed?.reason ?? ""))] : []),
                        trailing: trailing(step, fixing: fixing)
                    )
                    .symbolRole(Self.role(step))
                }
                switch shown {
                case .all: EmptyView()
                case .left:
                    let done = report.shown.count - report.left.count
                    if done > 0 {
                        PitonSettingRow(
                            "\(done) other check\(done == 1 ? "" : "s") passed", symbol: .system("checkmark.circle")
                        )
                        .symbolRole(.success)
                    }
                }
            }
        }

        private func listed(_ report: SetupReport) -> [SetupStepReport] {
            switch shown {
            case .all: report.shown
            case .left: report.left
            }
        }

        /// The symbol's color, the notes' beside it: one that's off is neither good nor bad.
        private static func role(_ step: SetupStepReport) -> Role {
            switch step.status {
            case .ok: .success
            case .off: .quiet
            case .missing: .warning
            case .failed: .danger
            }
        }

        private static func symbol(_ step: SetupStepReport) -> String {
            switch step.status {
            case .ok: "checkmark.circle"
            case .off: "minus.circle"
            case .missing: "circle.dashed"
            case .failed: "exclamationmark.triangle"
            }
        }

        /// What a done step says: only how others reach this Mac, which the user needs on them, or that none do.
        static func detail(_ step: SetupStepReport) -> String? {
            switch (step.step, step.status) {
            case (.remoteAccess, .ok(let detail)): detail.prefix(1).uppercased() + detail.dropFirst()
            case (.remoteAccess, .off): "Off: only this Mac connects"
            case (.prerequisites, _), (.configuration, _), (.cli, _), (.daemon, _), (.state, _),
                (.remoteAccess, .missing), (.remoteAccess, .failed):
                nil
            }
        }

        /// `text` with this user's home folder as `~`.
        static func short(_ text: String, home: String = NSHomeDirectory()) -> String {
            text.replacingOccurrences(of: home + "/", with: "~/")
        }

        /// What's wrong with a step, what it means when that isn't plain, and what the user does about it.
        private func notes(_ step: SetupStepReport) -> [SettingNote] {
            let consequence: [SettingNote] =
                switch step.step {
                case .prerequisites: [.note("Sessions may not start until this is fixed.", .warning)]
                case .daemon: [.note("This app would have nothing to connect to.", .warning)]
                case .configuration, .cli, .state, .remoteAccess: []
                }
            switch step.status {
            case .ok, .off: return []
            case .failed(let message): return [.warning(Self.short(message))] + consequence
            case .missing(let problems, let fix):
                let instructions: [String] =
                    switch fix {
                    case .manual(let instructions): instructions
                    case .apply: []
                    case .app:
                        switch setup.daemonStart {
                        case .app: []
                        case .command(let command): ["Run `\(command)` in a terminal (development build)."]
                        }
                    }
                return problems.map { .note(Self.short($0), .warning) } + consequence
                    + instructions.map { .note(Self.short($0), nil) }
            }
        }

        private func trailing(_ step: SetupStepReport, fixing: SetupStep?) -> SettingTrailing<AnyView> {
            if fixing == step.step { return .control(AnyView(PitonSpinner(.inline, tone: .accent))) }
            guard let action = action(step) else { return .none }
            return .control(
                AnyView(
                    Button(action) { fix(step) }
                        .buttonStyle(PitonButton(.outline, size: .s))
                        .disabled(fixing != nil)))
        }

        /// The button for a fix this app can do.
        private func action(_ step: SetupStepReport) -> String? {
            switch step.status {
            case .missing(_, .apply): "Fix"
            case .missing(_, .app):
                switch setup.daemonStart {
                case .app: "Turn On"
                case .command: nil
                }
            case .missing(_, .manual), .ok, .off, .failed: nil
            }
        }
    }
#endif
