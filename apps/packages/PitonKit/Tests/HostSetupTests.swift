#if os(macOS)
    import Foundation
    import Testing

    @testable import PitonKit

    /// Answers a setup with reports, in order (the last again), counting what it's asked.
    final class FakeSetupRunner: HostSetupRunning, @unchecked Sendable {
        struct Refused: Error, CustomStringConvertible { let description = "no" }

        let daemonStart = DaemonStart.app
        private let lock = NSLock()
        private var reports: [SetupReport?]
        private var counted = 0
        private let refusesFixes: Bool

        /// A nil report is a check that can't run.
        init(_ reports: [SetupReport?], refusesFixes: Bool = false) {
            self.reports = reports
            self.refusesFixes = refusesFixes
        }

        var checks: Int { lock.withLock { counted } }

        func check() async throws -> SetupReport {
            try await Task.sleep(for: .milliseconds(20))
            let report = lock.withLock {
                counted += 1
                return reports.count > 1 ? reports.removeFirst() : reports[0]
            }
            guard let report else { throw Refused() }
            return report
        }

        func apply(_ step: SetupStep) async throws -> SetupStepReport {
            if refusesFixes { throw Refused() }
            return try setupReport([step: "ok"]).steps[0]
        }

        func registerDaemon() throws {
            if refusesFixes { throw Refused() }
        }
    }

    /// A report with these steps: `ok`, `missing` (with a fix piton does), or `failed`.
    func setupReport(_ steps: KeyValuePairs<SetupStep, String>) throws -> SetupReport {
        let written = steps.map { step, status in
            #"{"step":"\#(step.rawValue)","status":"\#(status)","detail":"","message":"","problems":["p"],"#
                + #""fix":{"kind":"apply","summary":""}}"#
        }
        let json = #"{"format":1,"steps":[\#(written.joined(separator: ","))]}"#
        return try JSONDecoder().decode(SetupReport.self, from: Data(json.utf8))
    }

    /// Only the daemon keeps a Mac from being a host.
    @Test func onlyTheDaemonBlocksAHost() throws {
        #expect(try setupReport([.prerequisites: "ok", .daemon: "ok"]).readiness == .ready)
        #expect(try setupReport([.prerequisites: "missing", .state: "failed", .daemon: "ok"]).readiness == .usable)
        #expect(try setupReport([.prerequisites: "ok", .daemon: "missing"]).readiness == .blocked)
        #expect(try setupReport([.daemon: "failed"]).readiness == .blocked)
    }

    /// The host's state is only the user's business when it can't be used.
    @Test func theHostsStateShowsOnlyWhenItFails() throws {
        for quiet in ["ok", "missing"] {
            let report = try setupReport([.daemon: "ok", .state: quiet])
            #expect(report.shown.map(\.step) == [.daemon] && report.readiness == .ready)
        }
        let report = try setupReport([.daemon: "ok", .state: "failed"])
        #expect(report.shown.map(\.step) == [.daemon, .state] && report.left.map(\.step) == [.state])
    }

    /// Every window shares one check: asked again while it runs, or by a window opening after it, `piton` runs once.
    @Test @MainActor func windowsShareOneCheck() async throws {
        let runner = FakeSetupRunner([try setupReport([.daemon: "ok"])])
        let setup = HostSetup(runner: runner)
        async let first: Void = setup.checkOnce()
        async let second: Void = setup.check()
        _ = await (first, second)
        await setup.checkOnce()
        #expect(runner.checks == 1 && setup.readiness == .ready)
        await setup.check()
        #expect(runner.checks == 2)
    }

    /// Another host's setup (Piton Dev's) is checked and fixed with its own `piton` and folders, every time.
    @Test func aRunnerKeepsToItsHost() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "HostSetupTests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let piton = folder.appending(path: "piton")
        // Refuses with what it was asked.
        try Data("#!/bin/sh\necho \"$*\" >&2\nexit 9\n".utf8).write(to: piton)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: piton.path)
        let runner = SetupRunner(
            find: { .installed(piton) }, options: ["--config-home", "/dev-config", "--link", "/dev-link"],
            startCommand: "mise run dev")
        #expect(runner.daemonStart == .command("mise run dev"))
        let asked = "--json --config-home /dev-config --link /dev-link --binary \(piton.path)"
        for (run, wanted) in [(0, "setup check \(asked)"), (1, "setup apply cli \(asked)")] {
            do {
                if run == 0 { _ = try await runner.check() } else { _ = try await runner.apply(.cli) }
                Issue.record("it didn't refuse")
            } catch SetupRunner.Failure.exited(_, let stderr) {
                #expect(stderr == wanted)
            }
        }
    }

    /// Many at once, so their waits move between threads: each hears its `piton` exit.
    @Test(.timeLimit(.minutes(1))) func everyRunHearsItsExit() async throws {
        let runner = SetupRunner(find: { .installed(URL(filePath: "/usr/bin/false")) })
        let refused = await withTaskGroup(of: Bool.self) { runs in
            for _ in 0..<100 {
                runs.addTask {
                    do {
                        _ = try await runner.check()
                        return false
                    } catch SetupRunner.Failure.exited(let status, _) {
                        return status == 1
                    } catch {
                        return false
                    }
                }
            }
            return await runs.reduce(0) { $0 + ($1 ? 1 : 0) }
        }
        #expect(refused == 100)
    }

    @Test @MainActor func aCheckThatCantRunSaysWhy() async throws {
        let setup = HostSetup(runner: FakeSetupRunner([nil]))
        await setup.check()
        #expect(setup.state == .failed(reason: "no") && setup.readiness == nil)
    }

    @Test @MainActor func aFixChecksAgain() async throws {
        let missing = try setupReport([.cli: "missing", .daemon: "ok"])
        let setup = HostSetup(runner: FakeSetupRunner([missing, try setupReport([.cli: "ok", .daemon: "ok"])]))
        await setup.check()
        #expect(setup.readiness == .usable)
        await setup.fix(missing.steps[0])
        #expect(setup.readiness == .ready)
    }

    @Test @MainActor func aFixThatFailsKeepsTheReport() async throws {
        let missing = try setupReport([.cli: "missing", .daemon: "ok"])
        let setup = HostSetup(runner: FakeSetupRunner([missing], refusesFixes: true))
        await setup.check()
        await setup.fix(missing.steps[0])
        #expect(setup.state == .notFixed(missing, .cli, reason: "no") && setup.readiness == .usable)
    }
#endif
