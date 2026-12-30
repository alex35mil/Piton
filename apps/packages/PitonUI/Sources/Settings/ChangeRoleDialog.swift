#if os(macOS)
    import PitonKit
    import SwiftUI

    /// Changing what this Mac does, from the choice to the switch. Nothing changes before `apply`, and it runs at most
    /// once: a client's at the confirmation, a host's once this Mac's setup allows it, while the old connection still
    /// works. Closed first, it never does.
    @MainActor
    @Observable
    final class RoleChange {
        enum Stage {
            case choosing
            /// Confirmed for a host: this Mac's setup is checked, and shown when something is left.
            case preparing
            case closed
        }

        private(set) var stage = Stage.choosing
        let current: HostRoute
        var picked: MacRole
        var address: HostAddressDraft
        let setup: HostSetup
        private let apply: (HostRoute) -> Void

        init(
            from current: HostRoute, lastAddress: HostAddress?, setup: HostSetup, apply: @escaping (HostRoute) -> Void
        ) {
            self.current = current
            self.setup = setup
            self.apply = apply
            picked = current.role
            address = HostAddressDraft(lastAddress)
        }

        /// Whether another role is picked, with what it needs.
        var canConfirm: Bool {
            guard picked != current.role else { return false }
            switch picked {
            case .host: return true
            case .client: return address.addressByHost != nil
            }
        }

        func confirm() async {
            guard stage == .choosing, canConfirm else { return }
            switch picked {
            case .client:
                if let address = address.addressByHost { finish(.remote(address: address)) }
            case .host:
                stage = .preparing
                await checkAgain()
            }
        }

        func checkAgain() async {
            await setup.check()
            switchWhenReady()
        }

        func fix(_ step: SetupStepReport) async {
            await setup.fix(step)
            switchWhenReady()
        }

        /// Becomes a host with steps left, unless one of them is the daemon.
        func switchAnyway() {
            guard stage == .preparing else { return }
            switch setup.readiness {
            case .ready, .usable: finish(.thisMac)
            case .blocked, nil: break
            }
        }

        func cancel() { stage = .closed }

        private func switchWhenReady() {
            guard stage == .preparing else { return }
            switch setup.readiness {
            case .ready: finish(.thisMac)
            case .usable, .blocked, nil: break
            }
        }

        private func finish(_ route: HostRoute) {
            stage = .closed
            apply(route)
        }
    }

    /// Asks what this Mac should do, and is the confirmation: another role picked, it says what ends, and its button
    /// switches. Becoming a host, it checks this Mac first, and lists what's left when that isn't nothing.
    struct ChangeRoleDialog: View {
        let store: Store
        @Bindable var change: RoleChange
        let close: () -> Void
        @Environment(\.theme) private var theme

        /// Opens it in the window's dialog.
        static func open(in actions: ActionHandler, from mac: MacConnection) {
            let change = RoleChange(from: mac.route, lastAddress: mac.lastAddress, setup: mac.hostSetup) { route in
                actions.dialog = nil
                mac.apply(route)
            }
            let close = {
                change.cancel()
                actions.dialog = nil
            }
            actions.dialog = ModalDialog(
                ChangeRoleDialog(store: actions.store, change: change, close: close), cancel: close)
        }

        var body: some View {
            PitonDialog(
                title: title, message: message, actions: buttons, focus: .content,
                content: VStack(alignment: .leading, spacing: theme.space.m) { content }, cancel: close)
        }

        private var title: String {
            switch change.stage {
            case .choosing, .closed: "What should this Mac do?"
            case .preparing:
                switch change.setup.state {
                case .notChecked, .checking: "Checking this Mac…"
                case .failed: "Can't check this Mac"
                case .checked, .fixing, .notFixed: "Before this Mac is a host"
                }
            }
        }

        private var message: String? {
            switch change.stage {
            case .choosing, .closed: nil
            case .preparing: "Nothing has changed yet: this app still uses \(store.endpoint.label)."
            }
        }

        private var buttons: [DialogAction] {
            switch change.stage {
            case .choosing, .closed:
                return [
                    DialogAction(
                        title: "Switch to \(change.picked.title)", primary: true, disabled: !change.canConfirm
                    ) { Task { await change.confirm() } }
                ]
            case .preparing:
                let checkAgain = { Task { await change.checkAgain() } }
                switch change.setup.state {
                case .failed:
                    return [DialogAction(title: "Check Again", primary: true) { _ = checkAgain() }]
                case .notChecked, .checking, .checked, .fixing, .notFixed:
                    let waiting = change.setup.readiness == nil
                    let usable = change.setup.readiness == .usable
                    return [
                        DialogAction(title: "Check Again", disabled: waiting) { _ = checkAgain() },
                        DialogAction(
                            title: usable ? "Switch Anyway" : "Switch to Host", primary: true, disabled: !usable
                        ) { change.switchAnyway() },
                    ]
                }
            }
        }

        @ViewBuilder private var content: some View {
            switch change.stage {
            case .choosing, .closed:
                PitonChoiceCards(
                    "What this Mac does", selection: $change.picked,
                    choices: MacRole.allCases.map { $0.card(current: change.current.role) }, focusOnAppear: true)
                if change.picked != change.current.role {
                    PitonBanner(ending, role: .warning, style: .row)
                    switch change.picked {
                    case .client: HostAddressEntry(draft: $change.address)
                    case .host:
                        Text("Piton checks this Mac first. Nothing changes until it's ready.")
                            .font(theme.typography.content(.settings(.detail)))
                            .foregroundStyle(theme.secondary)
                    }
                }
            case .preparing:
                HostSetupSteps(setup: change.setup, shown: .left) { step in Task { await change.fix(step) } }
            }
        }

        /// What the switch ends, and what it doesn't.
        private var ending: String {
            var text =
                switch change.current {
                case .thisMac: "This app disconnects from this Mac. Its sessions keep running here"
                case .remote(let address): "This app disconnects from \(address.host). Its sessions keep running there"
                }
            text += ", but you won't see them in this app until you switch back."
            switch store.unsentWork.messages.count {
            case 0: break
            case 1: text += " 1 unsent message waits for the Mac it was written for."
            case let count: text += " \(count) unsent messages wait for the Mac they were written for."
            }
            return text
        }
    }
#endif
