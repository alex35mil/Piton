#if os(macOS)
    import PitonKit
    import SwiftUI

    @testable import PitonUI

    private let studio = HostAddress(host: "studio.ts.net", port: 7000)
    private let client = studio.map(HostRoute.remote(address:)) ?? .thisMac

    /// Changing what this Mac does, from `current` to `picked`; `confirmed`: once its check found `found`.
    private func role(
        _ name: String, _ about: String, from current: HostRoute, picked: MacRole?, _ found: FixtureSetup.Found,
        address: String? = nil, confirmed: Bool = false
    ) -> Screen {
        Screen("setup/role-\(name)", about, .mac(860, 800)) { stage in
            let change = RoleChange(
                from: current, lastAddress: studio, setup: HostSetup(runner: FixtureSetup(found)), apply: { _ in })
            if let picked { change.picked = picked }
            if let address { change.address.host = address }
            if confirmed { await change.confirm() }
            return ChangeRoleDialog(store: stage.store, change: change, close: {})
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .settingsWindow(stage.store)
        }
    }

    /// The welcome window on a Mac whose check found `found`; `checking`: still at it.
    private func onboarding(
        _ name: String, _ about: String, _ picked: MacRole, _ found: FixtureSetup.Found,
        checking: Bool = false
    ) -> Screen {
        Screen("setup/\(name)", about, .mac(fitting: Onboarding.width), chrome: .window) { stage in
            let setup = HostSetup(runner: FixtureSetup(found, takes: checking ? .seconds(60) : .milliseconds(20)))
            if !checking { await setup.check() }
            return Onboarding(setup: setup, lastAddress: nil, picked: picked, done: { _ in })
                .environment(ActionHandler(store: stage.store))
        }
    }

    /// Setting a Mac up, and changing what it's set up as.
    let setupScreens: [Screen] = [
        onboarding("welcome-host", "First launch, as the host", .host, .ready),
        onboarding("welcome-client", "First launch, using another Mac's Piton", .client, .ready),
        onboarding("welcome-broken", "First launch, with every step to fix", .host, .broken),
        onboarding("welcome-checking", "First launch, checking", .host, .ready, checking: true),
        role("same", "The role it has", from: .thisMac, picked: nil, .failure),
        role("to-client", "From host to client", from: .thisMac, picked: .client, .failure),
        role("bad-address", "An address that isn't one", from: .thisMac, picked: .client, .failure, address: "my mac"),
        role("to-host", "From client to host", from: client, picked: .host, .failure),
        role("blocked", "To host, without a daemon", from: client, picked: .host, .noToolsOrDaemon, confirmed: true),
        role("usable", "To host, with steps left", from: client, picked: .host, .noTools, confirmed: true),
        role("failed", "To host, when the check can't run", from: client, picked: .host, .failure, confirmed: true),
        Screen("setup/not-set-up", "The menu bar's prompt to set up", .mac(fitting: 280)) { _ in SetUpPrompt(open: {})
        },
    ]
#endif
