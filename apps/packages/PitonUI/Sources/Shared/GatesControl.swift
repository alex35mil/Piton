import PitonKit
import SwiftUI

/// Which workflow gates wait for the user: one select per gate (Plan, Submit, Ship), each Wait or Proceed. A gate that
/// proceeds shows in the warning color: the agent goes on there without asking. The new-session flow, a session's prompt
/// box, and a chat's bar show it; only the user changes it.
struct GatesControl: View {
    let gates: Gates
    let change: (Gates) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.xs) {
            ForEach(Gates.Gate.allCases, id: \.self) { gate in
                PitonSelect(
                    selection: Binding(
                        get: { gates[gate] },
                        set: { mode in
                            var next = gates
                            next[gate] = mode
                            if next != gates { change(next) }
                        }),
                    options: [(GateMode.wait, "\(Self.name(gate)): Wait"), (.proceed, "\(Self.name(gate)): Proceed")],
                    icon: .system(Self.symbol(gate)),
                    role: gates[gate] == .proceed ? .warning : nil
                )
                .help(Self.help(gate, gates[gate]))
            }
        }
    }

    static func name(_ gate: Gates.Gate) -> String {
        switch gate {
        case .plan: "Plan"
        case .submit: "Submit"
        case .ship: "Ship"
        }
    }

    private static func symbol(_ gate: Gates.Gate) -> String {
        switch gate {
        case .plan: "list.bullet.clipboard"
        case .submit: "arrow.up.doc"
        case .ship: "shippingbox"
        }
    }

    private static func help(_ gate: Gates.Gate, _ mode: GateMode) -> String {
        let what =
            switch gate {
            case .plan: "approving the plan (an issue labelled for plan approval always waits)"
            case .submit: "submitting: commit, push, and the pull request"
            case .ship: "shipping: the merge, Done, and cleanup"
            }
        switch mode {
        case .wait: return "Waits for you before \(what)"
        case .proceed: return "Goes on without asking before \(what)"
        }
    }
}
