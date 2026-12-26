#if os(macOS)
    import Foundation
    import Observation

    /// Whether a Mac can be a host, from its setup report. Only the daemon decides it: without one there's nothing for
    /// the app to connect to. The other steps can wait until after.
    public enum HostReadiness: Sendable, Hashable {
        case ready
        /// Every step left can be done later.
        case usable
        case blocked
    }

    extension SetupReport {
        /// The steps the app shows and counts, in order: all but the host's state, which is Piton's own business (the
        /// daemon makes it when it starts) unless it can't be used. `piton setup check` in a terminal lists every step.
        public var shown: [SetupStepReport] {
            steps.filter { step in
                switch (step.step, step.status) {
                case (.state, .ok), (.state, .off), (.state, .missing): false
                case (.state, .failed), (.prerequisites, _), (.configuration, _), (.cli, _), (.daemon, _),
                    (.remoteAccess, _):
                    true
                }
            }
        }

        /// The shown steps not done, in order.
        public var left: [SetupStepReport] {
            shown.filter { step in
                switch step.status {
                case .ok, .off: false
                case .missing, .failed: true
                }
            }
        }

        public var readiness: HostReadiness {
            let left = left
            if left.isEmpty { return .ready }
            return left.contains { $0.step == .daemon } ? .blocked : .usable
        }
    }

    /// What starts a daemon that isn't running.
    public enum DaemonStart: Sendable, Hashable {
        /// This app, which carries the daemon (a packaged build).
        case app
        /// The user, with this command in a terminal (a development build).
        case command(String)
    }

    /// What does a host's setup steps: `SetupRunner`, or a test's stand-in.
    public protocol HostSetupRunning: Sendable {
        var daemonStart: DaemonStart { get }
        func check() async throws -> SetupReport
        func apply(_ step: SetupStep) async throws -> SetupStepReport
        func registerDaemon() throws
    }

    /// This Mac's setup as a host: one check for the whole app. Every window and dialog shows this one, so a window
    /// opening never starts `piton` again, and asking while it runs waits for the run there is.
    @MainActor
    @Observable
    public final class HostSetup {
        public enum State: Sendable, Hashable {
            case notChecked
            /// Finding out; the report is the one from before, when there was one.
            case checking(previous: SetupReport?)
            case checked(SetupReport)
            /// Doing a step; the report is from before it.
            case fixing(SetupReport, SetupStep)
            /// A step couldn't be done; the report is from before it.
            case notFixed(SetupReport, SetupStep, reason: String)
            /// The check itself couldn't run.
            case failed(reason: String)
        }

        public private(set) var state: State = .notChecked
        public var daemonStart: DaemonStart { runner.daemonStart }
        private let runner: any HostSetupRunning
        @ObservationIgnored private var running: Task<Void, Never>?

        public init(runner: any HostSetupRunning) {
            self.runner = runner
        }

        /// Whether this Mac can be a host, once that's known; nil while it's being found out, or couldn't be.
        public var readiness: HostReadiness? {
            switch state {
            case .checked(let report), .notFixed(let report, _, _): report.readiness
            case .notChecked, .checking, .fixing, .failed: nil
            }
        }

        /// The last report, whatever happened since.
        private var latest: SetupReport? {
            switch state {
            case .checked(let report), .fixing(let report, _), .notFixed(let report, _, _): report
            case .checking(let previous): previous
            case .notChecked, .failed: nil
            }
        }

        /// Checks unless that was done or is running: for a view that appears.
        public func checkOnce() async {
            switch state {
            case .notChecked: await check()
            case .checking, .checked, .fixing, .notFixed, .failed: break
            }
        }

        /// Checks again, or waits for the check or the fix that's running (a fix ends with a check).
        public func check() async {
            await alone { [self] in
                state = .checking(previous: latest)
                await report()
            }
        }

        /// Does what this app can do for a step, then checks again. Nothing for a step only the user can do.
        public func fix(_ step: SetupStepReport) async {
            switch (state, step.status) {
            case (.checked(let report), .missing(_, let fix)), (.notFixed(let report, _, _), .missing(_, let fix)):
                await self.fix(step.step, by: fix, from: report)
            case (.notChecked, _), (.checking, _), (.fixing, _), (.failed, _), (_, .ok), (_, .off),
                (_, .failed):
                break
            }
        }

        private func fix(_ step: SetupStep, by fix: SetupFix, from report: SetupReport) async {
            await alone { [self] in
                state = .fixing(report, step)
                do {
                    switch fix {
                    case .apply: _ = try await runner.apply(step)
                    case .app: try runner.registerDaemon()
                    case .manual: break
                    }
                } catch {
                    state = .notFixed(report, step, reason: String(describing: error))
                    return
                }
                await self.report()
            }
        }

        private func report() async {
            do {
                state = .checked(try await runner.check())
            } catch {
                state = .failed(reason: String(describing: error))
            }
        }

        /// One at a time, and to its end even when the view that asked for it goes away.
        private func alone(_ work: @escaping @MainActor () async -> Void) async {
            if let running { return await running.value }
            let task = Task {
                await work()
                running = nil
            }
            running = task
            await task.value
        }
    }
#endif
