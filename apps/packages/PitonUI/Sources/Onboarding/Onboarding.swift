#if os(macOS)
    import PitonKit
    import SwiftUI

    /// The Mac's first launch, before it was ever set up: what this Mac does for piton, then, for a host, its setup steps
    /// with their fixes, or, for a client, its host's address. `done` gets the choice; from then on it's changed in
    /// Settings (`ChangeRoleDialog`), and this never shows again. A window of its own, of one width and as tall as what it
    /// shows: an address, or every step with what's wrong. Steps too tall for the screen scroll above the buttons.
    public struct Onboarding: View {
        let setup: HostSetup
        let done: (HostRoute) -> Void
        @State private var picked: MacRole
        @State private var address: HostAddressDraft
        @Environment(\.theme) private var theme

        public init(setup: HostSetup, lastAddress: HostAddress?, done: @escaping (HostRoute) -> Void) {
            self.init(setup: setup, lastAddress: lastAddress, picked: .host, done: done)
        }

        init(setup: HostSetup, lastAddress: HostAddress?, picked: MacRole, done: @escaping (HostRoute) -> Void) {
            self.setup = setup
            self.done = done
            _picked = State(initialValue: picked)
            _address = State(initialValue: HostAddressDraft(lastAddress))
        }

        static let width: CGFloat = 580
        /// Room on the screen for all but the steps: the title bar, the choices, the buttons, and some air around the
        /// window.
        private static let besideSteps: CGFloat = 400

        /// How tall the steps get before they scroll.
        private var stepsLimit: CGFloat {
            max(200, (NSScreen.main?.visibleFrame.height ?? 800) - Self.besideSteps)
        }

        public var body: some View {
            VStack(alignment: .leading, spacing: theme.space.l) {
                VStack(alignment: .leading, spacing: theme.space.xs) {
                    Text("Welcome to Piton")
                        .font(theme.typography.content(.settings(.title)).weight(.semibold))
                        .foregroundStyle(theme.text)
                    Text("What should this Mac do? You can change it later in Settings › Connection.")
                        .font(theme.typography.content(.callout))
                        .foregroundStyle(theme.secondary)
                }
                PitonChoiceCards(
                    "What this Mac does", selection: $picked, choices: MacRole.allCases.map { $0.card() })
                switch picked {
                case .host: host
                case .client: client
                }
            }
            .padding(.horizontal, theme.space.xl)
            // The title bar's empty row is above it.
            .padding(.top, theme.space.s)
            .padding(.bottom, theme.space.xl)
            .frame(width: Self.width, alignment: .topLeading)
            .fixedSize(horizontal: false, vertical: true)
            .background(theme.surface(.base).ignoresSafeArea())
            .background(WindowCentering())
        }

        @ViewBuilder private var host: some View {
            FittedScroll(min: 0, max: stepsLimit) {
                HostSetupSteps(setup: setup, shown: .all) { step in Task { await setup.fix(step) } }
            }
            .task { await setup.checkOnce() }
            HStack(spacing: theme.space.s) {
                Spacer()
                Button("Check Again") { Task { await setup.check() } }
                    .buttonStyle(PitonButton(.ghost, role: .quiet))
                    .disabled(isWorking)
                Button(setup.readiness == .usable ? "Continue Anyway" : "Continue") { done(.thisMac) }
                    .buttonStyle(PitonButton(.filled))
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canBeHost)
            }
        }

        /// A check or a fix is running: another would only wait for it.
        private var isWorking: Bool {
            switch setup.state {
            case .notChecked, .checking, .fixing: true
            case .checked, .notFixed, .failed: false
            }
        }

        private var canBeHost: Bool {
            switch setup.readiness {
            case .ready, .usable: true
            case .blocked, nil: false
            }
        }

        @ViewBuilder private var client: some View {
            HostAddressEntry(draft: $address)
            HStack {
                Spacer()
                Button("Connect") {
                    if let address = address.addressByHost { done(.remote(address: address)) }
                }
                .buttonStyle(PitonButton(.filled))
                .keyboardShortcut(.defaultAction)
                .disabled(address.addressByHost == nil)
            }
        }
    }

    /// In place of what needs a Mac that's set up (Settings, the menu bar): where to do that.
    public struct SetUpPrompt: View {
        let open: () -> Void
        @Environment(\.theme) private var theme

        /// `open` shows the window that sets the Mac up (`Onboarding`).
        public init(open: @escaping () -> Void) {
            self.open = open
        }

        public var body: some View {
            VStack(alignment: .leading, spacing: theme.space.m) {
                VStack(alignment: .leading, spacing: theme.space.xs) {
                    Text("Piton isn't set up yet")
                        .font(theme.typography.content(.headline))
                        .foregroundStyle(theme.text)
                    Text("Choose what this Mac does first.")
                        .font(theme.typography.content(.callout))
                        .foregroundStyle(theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Button("Set Up…", action: open)
                    .buttonStyle(PitonButton(.outline))
            }
            .padding(theme.space.l)
            .frame(width: 280, alignment: .leading)
            .background(theme.surface(.base).ignoresSafeArea())
        }
    }

    extension MacRole {
        var title: String {
            switch self {
            case .host: "Host"
            case .client: "Client"
            }
        }

        var explanation: String {
            switch self {
            case .host: "Runs your agents and keeps your projects and sessions."
            case .client: "Shows the sessions of another Mac that runs your agents, over Tailscale."
            }
        }

        /// Its card where a role is chosen; `current` is the role this Mac has now, when it has one.
        func card(current: MacRole? = nil) -> ChoiceCard<MacRole> {
            let symbol =
                switch self {
                case .host: "macstudio"
                case .client: "laptopcomputer"
                }
            return ChoiceCard(
                value: self, title: title, description: explanation, symbol: .system(symbol),
                badge: current == self ? "Now" : nil)
        }
    }
#endif
