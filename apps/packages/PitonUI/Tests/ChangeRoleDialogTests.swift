#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// When changing what this Mac does switches, and when it doesn't.
    @MainActor
    @Suite(.serialized)
    struct ChangeRoleDialogTests {
        /// Reports in order, the last one again; nil is a check that can't run.
        private final class Runner: HostSetupRunning, @unchecked Sendable {
            struct CantRun: Error {}
            let daemonStart = DaemonStart.app
            private let lock = NSLock()
            private var reports: [SetupReport?]

            private let takes: Duration

            init(_ reports: [SetupReport?], takes: Duration = .milliseconds(20)) {
                self.reports = reports
                self.takes = takes
            }

            func check() async throws -> SetupReport {
                try await Task.sleep(for: takes)
                let report = lock.withLock { reports.count > 1 ? reports.removeFirst() : reports[0] }
                guard let report else { throw CantRun() }
                return report
            }
            func apply(_ step: SetupStep) async throws -> SetupStepReport { throw CantRun() }
            func registerDaemon() throws {}
        }

        private final class Applied { var routes: [HostRoute] = [] }

        private static func report(tools: String = "ok", daemon: String = "ok") throws -> SetupReport {
            func step(_ name: String, _ status: String, _ fix: String) -> String {
                #"{"step":"\#(name)","status":"\#(status)","detail":"","problems":["\#(name) isn't there"],"#
                    + #""fix":{"kind":"\#(fix)","summary":"","instructions":["Install it"]}}"#
            }
            let json =
                #"{"format":1,"steps":[\#(step("prerequisites", tools, "manual")),\#(step("daemon", daemon, "app"))]}"#
            return try JSONDecoder().decode(SetupReport.self, from: Data(json.utf8))
        }

        private let studio = HostAddress(host: "studio.ts.net", port: 7000)!

        private func change(from current: HostRoute, _ reports: [SetupReport?], _ applied: Applied) -> RoleChange {
            RoleChange(from: current, lastAddress: studio, setup: HostSetup(runner: Runner(reports))) {
                applied.routes.append($0)
            }
        }

        @Test func theRoleItHasIsNoChange() async throws {
            let applied = Applied()
            let change = change(from: .thisMac, [try Self.report()], applied)
            #expect(!change.canConfirm)
            await change.confirm()
            #expect(applied.routes.isEmpty && change.stage == .choosing)
        }

        @Test func aClientNeedsAnAddress() async throws {
            let applied = Applied()
            let change = change(from: .thisMac, [nil], applied)
            change.picked = .client
            change.address.host = "my mac"
            #expect(!change.canConfirm)
            await change.confirm()
            #expect(applied.routes.isEmpty)
            change.address.host = "studio.ts.net"
            await change.confirm()
            #expect(applied.routes == [.remote(address: studio)])
        }

        /// The dialog shows no port, so the last host's own never goes to another host.
        @Test func anotherHostHasTheDefaultPort() async throws {
            let applied = Applied()
            let change = change(from: .thisMac, [nil], applied)
            change.picked = .client
            change.address.host = "mini.ts.net"
            await change.confirm()
            #expect(applied.routes == [.remote(address: try #require(HostAddress(host: "mini.ts.net", port: 7357)))])
        }

        @Test func aReadyMacBecomesAHostAtOnce() async throws {
            let applied = Applied()
            let change = change(from: .remote(address: studio), [try Self.report()], applied)
            change.picked = .host
            await change.confirm()
            #expect(applied.routes == [.thisMac])
        }

        @Test func stepsLeftWaitForSwitchAnyway() async throws {
            let applied = Applied()
            let change = change(from: .remote(address: studio), [try Self.report(tools: "missing")], applied)
            change.picked = .host
            await change.confirm()
            #expect(applied.routes.isEmpty && change.stage == .preparing)
            change.switchAnyway()
            change.switchAnyway()
            #expect(applied.routes == [.thisMac])
        }

        @Test func withoutADaemonItStaysAsItWas() async throws {
            let applied = Applied()
            let change = change(
                from: .remote(address: studio), [try Self.report(daemon: "missing"), nil, try Self.report()], applied)
            change.picked = .host
            await change.confirm()
            change.switchAnyway()
            // Nor when the check can't run.
            await change.checkAgain()
            change.switchAnyway()
            #expect(applied.routes.isEmpty)
            await change.checkAgain()
            #expect(applied.routes == [.thisMac])
        }

        @Test func closedDuringTheCheckItNeverSwitches() async throws {
            let applied = Applied()
            let change = change(from: .remote(address: studio), [try Self.report()], applied)
            change.picked = .host
            async let confirmed: Void = change.confirm()
            await Task.yield()
            change.cancel()
            await confirmed
            #expect(applied.routes.isEmpty && change.setup.readiness == .ready)
        }

        /// What `piton setup check` says on a Mac with everything, but its CLI link.
        private static func fullReport() throws -> SetupReport {
            let home = NSHomeDirectory()
            func done(_ step: String, _ detail: String) -> String {
                #"{"step":"\#(step)","status":"ok","detail":"\#(detail)"}"#
            }
            let link =
                #"{"step":"cli","status":"missing","problems":["\#(home)/.local/bin/piton doesn't exist"],"#
                + #""fix":{"kind":"apply","summary":"Link it"}}"#
            let steps = [
                done(
                    "prerequisites",
                    #"pi: \#(home)/.local/share/mise/installs/pi/bin/pi\nmise: \#(home)/.local/bin/mise"#),
                done("configuration", "\(home)/.config/piton"), link,
                done("daemon", "running on \(home)/.local/state/piton/piton.sock"),
                done("state", "\(home)/.local/state/piton/piton.db"),
                done("remote_access", "clients connect to my-mac.example.ts.net, port 7357"),
            ]
            let json = #"{"format":1,"steps":[\#(steps.joined(separator: ","))]}"#
            return try JSONDecoder().decode(SetupReport.self, from: Data(json.utf8))
        }

        /// A done step is its name, but for how others reach this Mac; the details are the terminal's.
        @Test func doneStepsSayOnlyWhatTheUserNeeds() throws {
            let report = try Self.fullReport()
            #expect(report.shown.map(\.step) == [.prerequisites, .configuration, .cli, .daemon, .remoteAccess])
            #expect(
                report.shown.compactMap(HostSetupSteps.detail)
                    == ["Clients connect to my-mac.example.ts.net, port 7357"])
        }

        @Test func theHomeFolderIsATilde() {
            #expect(
                HostSetupSteps.short("/Users/me/bin points to /Users/me/x, not /Users/mel/x", home: "/Users/me")
                    == "~/bin points to ~/x, not /Users/mel/x")
        }

        /// Every step with something wrong.
        private static func brokenReport() throws -> SetupReport {
            func missing(_ step: String, _ problem: String, _ instruction: String) -> String {
                #"{"step":"\#(step)","status":"missing","problems":["\#(problem)"],"#
                    + #""fix":{"kind":"manual","instructions":["\#(instruction)"]}}"#
            }
            let steps = [
                missing(
                    "prerequisites", "pi isn't installed (looked for pi on the login shell's PATH)",
                    "pi: `npm install -g @earendil-works/pi-coding-agent`"),
                missing("configuration", "config.toml: expected a table", "Fix the files named above"),
                missing("cli", "~/.local/bin isn't on your shell's PATH", "Add ~/.local/bin to PATH"),
                missing("daemon", "the daemon isn't running", "Start it"),
                #"{"step":"state","status":"failed","message":"the database is from a newer Piton"}"#,
                missing("remote_access", "tailscale isn't running", "Start Tailscale and sign in"),
            ]
            let json = #"{"format":1,"steps":[\#(steps.joined(separator: ","))]}"#
            return try JSONDecoder().decode(SetupReport.self, from: Data(json.utf8))
        }

        /// Onboarding on a Mac with `report`, and the height its window takes for it.
        private func onboarding(_ report: SetupReport, _ picked: MacRole) async throws -> (view: AnyView, size: CGSize)
        {
            let setup = HostSetup(runner: Runner([report]))
            await setup.check()
            let view = AnyView(Onboarding(setup: setup, lastAddress: nil, picked: picked, done: { _ in }))
            let host = NSHostingView(
                rootView: AnyView(view.environment(\.theme, Theme(Theme.builtIn, appearance: .dark))))
            let window = NSWindow(
                contentRect: CGRect(x: 0, y: 0, width: Onboarding.width, height: 600), styleMask: [.titled],
                backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            for _ in 0..<12 {
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
            }
            return (view, host.fittingSize)
        }

        /// The window is as tall as what it shows, at one width, and never taller than the screen.
        @Test func onboardingFitsItsContent() async throws {
            let client = try await onboarding(try Self.fullReport(), .client).size
            let host = try await onboarding(try Self.fullReport(), .host).size
            let broken = try await onboarding(try Self.brokenReport(), .host).size
            #expect(client.height < host.height && host.height < broken.height)
            #expect(Set([client.width, host.width, broken.width]) == [Onboarding.width])
            #expect(broken.height < NSScreen.main?.visibleFrame.height ?? 800)
        }

        /// Turned off, or not installed, remote access is the user's choice: nothing to fix, and nothing in the way.
        @Test func remoteAccessOffIsNoProblem() throws {
            let json =
                #"{"format":1,"steps":[{"step":"daemon","status":"ok","detail":""},"#
                + #"{"step":"remote_access","status":"off","detail":"tailscale isn't installed"}]}"#
            let report = try JSONDecoder().decode(SetupReport.self, from: Data(json.utf8))
            #expect(report.left.isEmpty && report.readiness == .ready)
            #expect(report.shown.compactMap(HostSetupSteps.detail) == ["Off: only this Mac connects"])
        }

        /// Checking again keeps the window as it is: the spinner takes the room the steps had.
        @Test func checkingAgainKeepsTheHeight() async throws {
            for report in [try Self.fullReport(), try Self.brokenReport()] {
                let setup = HostSetup(runner: Runner([report], takes: .milliseconds(300)))
                await setup.check()
                let host = NSHostingView(
                    rootView: AnyView(
                        HostSetupSteps(setup: setup, shown: .all, fix: { _ in }).frame(width: 532)
                            .environment(\.theme, Theme(Theme.builtIn, appearance: .dark))))
                host.layoutSubtreeIfNeeded()
                let before = host.fittingSize
                async let again: Void = setup.check()
                // Until it has started; the check itself takes longer than that.
                for _ in 0..<1000 where setup.state == .checked(report) { await Task.yield() }
                #expect(setup.state == .checking(previous: report))
                host.layoutSubtreeIfNeeded()
                #expect(host.fittingSize == before)
                await again
            }
        }

        /// Centered as the system does it, a quarter of the free height above, until the user takes over; then its top stays, but for a foot past the screen's.
        @Test func theWindowStaysWhereItBelongs() {
            let screen = CGRect(x: 0, y: 0, width: 1000, height: 800)
            let top = CGPoint(x: 100, y: 700)
            func origin(_ height: CGFloat, centered: Bool) -> CGPoint {
                WindowCentering.origin(
                    of: CGSize(width: 580, height: height), topLeft: top, on: screen, centered: centered)
            }
            #expect(origin(400, centered: true) == CGPoint(x: 210, y: 300))
            #expect(origin(800, centered: true) == CGPoint(x: 210, y: 0))
            #expect(origin(400, centered: false) == CGPoint(x: 100, y: 300))
            #expect(origin(750, centered: false) == CGPoint(x: 100, y: 0))
        }

        /// Pictures of the dialog and onboarding, for a look by eye: written only when asked for.
        @Test(.enabled(if: ProcessInfo.processInfo.environment["PITON_SETTING_SHOTS"] != nil))
        func pictures() async throws {
            let folder = URL(fileURLWithPath: ProcessInfo.processInfo.environment["PITON_SETTING_SHOTS"]!)
            let store = Store(endpoint: studio.endpoint, client: "tests", device: .mac, unsent: .memory)
            let applied = Applied()
            func dialog(_ change: RoleChange) -> AnyView {
                AnyView(ChangeRoleDialog(store: store, change: change, close: {}))
            }
            let toClient = change(from: .thisMac, [nil], applied)
            toClient.picked = .client
            let badAddress = change(from: .thisMac, [nil], applied)
            badAddress.picked = .client
            badAddress.address.host = "my mac"
            let toHost = change(from: .remote(address: studio), [nil], applied)
            toHost.picked = .host
            let blocked = change(
                from: .remote(address: studio), [try Self.report(tools: "missing", daemon: "missing")], applied)
            blocked.picked = .host
            await blocked.confirm()
            let usable = change(from: .remote(address: studio), [try Self.report(tools: "missing")], applied)
            usable.picked = .host
            await usable.confirm()
            let failed = change(from: .remote(address: studio), [nil], applied)
            failed.picked = .host
            await failed.confirm()
            let welcomeHost = try await onboarding(try Self.fullReport(), .host)
            let welcomeClient = try await onboarding(try Self.fullReport(), .client)
            let welcomeBroken = try await onboarding(try Self.brokenReport(), .host)
            let slow = HostSetup(runner: Runner([try Self.fullReport()], takes: .seconds(60)))
            let check = Task { await slow.check() }
            defer { check.cancel() }
            let checkingView = AnyView(Onboarding(setup: slow, lastAddress: nil, done: { _ in }))
            let shots: [(String, AnyView, CGSize)] = [
                ("role-same", dialog(change(from: .thisMac, [nil], applied)), CGSize(width: 860, height: 800)),
                ("role-to-client", dialog(toClient), CGSize(width: 860, height: 800)),
                ("role-bad-address", dialog(badAddress), CGSize(width: 860, height: 800)),
                ("role-to-host", dialog(toHost), CGSize(width: 860, height: 800)),
                ("role-blocked", dialog(blocked), CGSize(width: 860, height: 800)),
                ("role-usable", dialog(usable), CGSize(width: 860, height: 800)),
                ("role-failed", dialog(failed), CGSize(width: 860, height: 800)),
                ("onboarding", welcomeHost.view, welcomeHost.size),
                ("onboarding-client", welcomeClient.view, welcomeClient.size),
                ("onboarding-broken", welcomeBroken.view, welcomeBroken.size),
                ("onboarding-checking", checkingView, welcomeHost.size),
                ("set-up-prompt", AnyView(SetUpPrompt(open: {})), CGSize(width: 280, height: 160)),
            ]
            for (name, view, size) in shots {
                let theme = Theme(Theme.builtIn, appearance: .dark)
                let host = NSHostingView(
                    rootView: AnyView(
                        view.frame(width: size.width, height: size.height).background(theme.surface(.base))
                            .environment(ActionHandler(store: store)).environment(\.theme, theme)))
                host.frame = CGRect(origin: .zero, size: size)
                let window = NSWindow(
                    contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
                window.isReleasedWhenClosed = false
                window.contentView = host
                for _ in 0..<12 {
                    host.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(20))
                }
                let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                host.cacheDisplay(in: host.bounds, to: rep)
                try #require(rep.representation(using: .png, properties: [:]))
                    .write(to: folder.appending(path: "\(name).png"))
            }
        }
    }
#endif
