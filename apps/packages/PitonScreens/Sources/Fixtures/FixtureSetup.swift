#if os(macOS)
    import Foundation

    @testable import PitonKit

    /// Setting this Mac up as a host, with a fixed answer: nothing on the Mac is checked or changed.
    struct FixtureSetup: HostSetupRunning {
        /// What a check finds.
        enum Found: Sendable {
            /// Everything but the command-line link.
            case ready
            /// Something wrong in every step.
            case broken
            /// The tools aren't installed.
            case noTools
            /// Neither the tools nor the daemon are there.
            case noToolsOrDaemon
            /// The check can't run.
            case failure
        }

        struct CannotRun: Error {}

        private let found: Found
        private let takes: Duration
        let daemonStart = DaemonStart.app

        init(_ found: Found, takes: Duration = .milliseconds(20)) {
            self.found = found
            self.takes = takes
        }

        func check() async throws -> SetupReport {
            try await Task.sleep(for: takes)
            let steps: [JSON] =
                switch found {
                case .ready:
                    [
                        done("prerequisites", "pi: ~/.local/share/mise/installs/pi/bin/pi"),
                        done("configuration", "~/.config/piton"),
                        [
                            "step": "cli", "status": "missing", "problems": ["~/.local/bin/piton doesn't exist"],
                            "fix": ["kind": "apply", "summary": "Link it"],
                        ],
                        done("daemon", "running on ~/.local/state/piton/piton.sock"),
                        done("state", "~/.local/state/piton/piton.db"),
                        done("remote_access", "clients connect to my-mac.example.ts.net, port 7357"),
                    ]
                case .broken:
                    [
                        missing(
                            "prerequisites", "pi isn't installed (looked for pi on the login shell's PATH)",
                            "pi: `npm install -g @earendil-works/pi-coding-agent`"),
                        missing("configuration", "config.toml: expected a table", "Fix the files named above"),
                        missing("cli", "~/.local/bin isn't on your shell's PATH", "Add ~/.local/bin to PATH"),
                        missing("daemon", "the daemon isn't running", "Start it"),
                        ["step": "state", "status": "failed", "message": "the database is from a newer Piton"],
                        missing("remote_access", "tailscale isn't running", "Start Tailscale and sign in"),
                    ]
                case .noTools:
                    [missing("prerequisites", "pi isn't installed", "Install it"), done("daemon", "")]
                case .noToolsOrDaemon:
                    [
                        missing("prerequisites", "pi isn't installed", "Install it"),
                        missing("daemon", "the daemon isn't running", "Start it"),
                    ]
                case .failure: throw CannotRun()
                }
            let report: JSON = ["format": 1, "steps": .array(steps)]
            return try report.decode(SetupReport.self)
        }

        func apply(_ step: SetupStep) async throws -> SetupStepReport { throw CannotRun() }
        func registerDaemon() throws {}

        private func done(_ step: String, _ detail: String) -> JSON {
            ["step": .string(step), "status": "ok", "detail": .string(detail)]
        }

        private func missing(_ step: String, _ problem: String, _ instruction: String) -> JSON {
            [
                "step": .string(step), "status": "missing", "problems": [.string(problem)],
                "fix": ["kind": "manual", "instructions": [.string(instruction)]],
            ]
        }
    }
#endif
