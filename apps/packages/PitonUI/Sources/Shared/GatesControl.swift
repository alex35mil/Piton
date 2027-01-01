import PitonKit
import SwiftUI

/// Which workflow gates wait for the user: one prompt control (`figure.teen.shield.fill`) naming the gates that ask
/// (`Gates: Plan & Submit`, `Gates: All`, `Gates: None`; on a compact width how many ask, `Gates: 2`), never colored by
/// what they are. It opens a dialog with a switch per gate (on: the agent asks you there, off: it goes on without
/// asking); an off gate has a warning symbol beside its switch whose tooltip says what the agent does without asking.
/// ↑↓ move, Space or ↩ flips the highlighted gate, Esc closes; `prompt.open_gates` (⇧⌘G) opens it. The new-session flow,
/// a session's prompt box, and a chat's show it; only the user changes it.
struct GatesControl: View {
    let setting: GatesSetting
    @Environment(\.horizontalSizeClass) private var width

    private var gates: Gates { setting.gates }

    var body: some View {
        GatesDialogOpener(setting: setting) { isOpen, open in
            Button(action: open) {
                SelectTriggerLabel(
                    label: .text(Self.label(gates, compact: width == .compact)), icon: .system(Self.symbol))
            }
            .buttonStyle(PitonButton(prompt: .label))
            // Only while the dialog is closed: open, it would cover the dialog, which says it all.
            .pitonTooltip(isOpen ? nil : Self.summary(gates), tap: .containerClicks)
            .accessibilityLabel("Gates")
            .accessibilityValue(Self.summary(gates))
        }
    }

    static let symbol = "figure.teen.shield.fill"

    /// The box's text: the gates that ask, by name (`Gates: Plan & Submit`), all or none in a word; on a compact width
    /// how many ask (`Gates: 2`).
    static func label(_ gates: Gates, compact: Bool) -> String {
        let asking = Gates.Gate.allCases.filter { gates[$0] }
        switch asking.count {
        case Gates.Gate.allCases.count: return "Gates: All"
        case 0: return "Gates: None"
        default:
            return compact ? "Gates: \(asking.count)" : "Gates: " + asking.map(name).joined(separator: " & ")
        }
    }

    /// The gates in words, for the box's tooltip: where the agent asks and where it goes on.
    static func summary(_ gates: Gates) -> String {
        let asking = Gates.Gate.allCases.filter { gates[$0] }.map(name)
        let going = Gates.Gate.allCases.filter { !gates[$0] }.map(name)
        switch (asking.isEmpty, going.isEmpty) {
        case (_, true): return "Asks you before \(list(asking))"
        case (true, _): return "Goes on without asking before \(list(going))"
        case (false, false): return "Asks you before \(list(asking)); goes on without asking before \(list(going))"
        }
    }

    static func name(_ gate: Gates.Gate) -> String {
        switch gate {
        case .plan: "Plan"
        case .submit: "Submit"
        case .ship: "Ship"
        }
    }

    private static func list(_ names: [String]) -> String {
        switch names.count {
        case 0, 1: names.first ?? ""
        case 2: "\(names[0]) and \(names[1])"
        default: names.dropLast().joined(separator: ", ") + ", and " + (names.last ?? "")
        }
    }
}

/// Which gates wait for the user, and where a change goes: the gates with the user's flip, and the one they flipped.
struct GatesSetting {
    let gates: Gates
    let change: (Gates, Gates.Gate) -> Void
}

/// Opens the gates dialog above `content`, which draws what opens it from whether it's open and how to open it.
struct GatesDialogOpener<Content: View>: View {
    let setting: GatesSetting
    @ViewBuilder let content: (_ isOpen: Bool, _ open: @escaping () -> Void) -> Content
    @State private var frame: CGRect = .zero
    @State private var dialog: GatesDialog?
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        content(isShown, open)
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                frame = $0
                if isShown { actions.menu?.anchor = $0 }
            }
            // The open dialog follows the gates as they change (its own flips come back through the caller).
            .onChange(of: setting.gates) { _, now in dialog?.gates = now }
            .onPromptRequest(\.gates) { _ in open() }
    }

    private var isShown: Bool { dialog != nil && actions.menu?.id == dialog?.menuID }

    private func open() {
        // The box's tooltip, if it shows, would cover the dialog.
        actions.tooltip = nil
        let dialog = GatesDialog(gates: setting.gates, change: setting.change) { close() }
        self.dialog = dialog
        let menu = WindowMenu(anchor: frame, content: AnyView(GatesDialogView(dialog: dialog)), keys: dialog)
        dialog.menuID = menu.id
        actions.menu = menu
    }

    private func close() {
        if isShown { actions.menu = nil }
        dialog = nil
    }
}

/// The gates control's open dialog: the gates as they are now, the highlighted one, and the keys the window hands it.
@MainActor @Observable
final class GatesDialog: OverlayKeys {
    var gates: Gates
    private(set) var focus: Gates.Gate = .plan
    /// The window menu showing it: the control compares it with the window's to know it's still open.
    @ObservationIgnored var menuID: UUID?
    @ObservationIgnored private let change: (Gates, Gates.Gate) -> Void
    @ObservationIgnored private let close: () -> Void

    init(gates: Gates, change: @escaping (Gates, Gates.Gate) -> Void, close: @escaping () -> Void) {
        self.gates = gates
        self.change = change
        self.close = close
    }

    /// Flips `gate`, highlighting it: the change goes to the caller at once.
    func flip(_ gate: Gates.Gate) {
        focus = gate
        gates[gate].toggle()
        change(gates, gate)
    }

    func highlight(_ gate: Gates.Gate) { focus = gate }

    var chords: [KeyChord] {
        [KeyChord(.up), KeyChord(.down), KeyChord(.space), KeyChord(.return), KeyChord(.escape)]
    }

    func press(_ chord: KeyChord) -> Bool {
        let all = Gates.Gate.allCases
        let index = all.firstIndex(of: focus) ?? 0
        switch chord {
        case KeyChord(.up): focus = all[max(index - 1, 0)]
        case KeyChord(.down): focus = all[min(index + 1, all.count - 1)]
        case KeyChord(.space), KeyChord(.return): flip(focus)
        case KeyChord(.escape): close()
        default: return false
        }
        return true
    }
}

/// The gates dialog as the window's menu: a title, then a row per gate with its symbol, name, what it covers, the
/// warning symbol while it goes on without asking, and its switch.
private struct GatesDialogView: View {
    let dialog: GatesDialog
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            SectionLabel("Approval Needed For")
                .padding(.horizontal, theme.space.m)
                .padding(.top, theme.space.s + theme.length("row.inset"))
                .padding(.bottom, theme.length("row.inset"))
            ForEach(Gates.Gate.allCases, id: \.self) { gate in row(gate) }
        }
        .padding(.bottom, theme.length("row.inset"))
        .menuSurface(width: min(max(theme.length("menu.width.min"), 340), theme.length("menu.width.max")))
    }

    private func row(_ gate: Gates.Gate) -> some View {
        let asks = dialog.gates[gate]
        return HStack(spacing: theme.space.s + 2) {
            Image(systemName: gate.symbol)
                .font(.system(size: theme.typography.points(.menuRow(.title))))
                .foregroundStyle(theme.secondary)
                .frame(width: theme.typography.points(.menuRow(.title)) * 1.4)
            VStack(alignment: .leading, spacing: 1) {
                Text(GatesControl.name(gate))
                    .font(theme.typography.content(.menuRow(.title)))
                    .foregroundStyle(theme.text)
                Text(gate.covers)
                    .font(theme.typography.content(.menuRow(.detail)))
                    .foregroundStyle(theme.dim)
                    .lineLimit(1)
            }
            Spacer(minLength: theme.space.m)
            GateSwitch(gate: gate, asks: asks) { dialog.flip(gate) }
        }
        .padding(.horizontal, theme.length("row.padding.horizontal"))
        .padding(.vertical, theme.space.s)
        .stateLayers(
            dialog.focus == gate ? .read("row.selected", from: theme) : StateLayers(),
            radius: theme.length("row.radius")
        )
        .contentShape(Rectangle())
        .onTapGesture { dialog.flip(gate) }
        #if os(macOS)
            .onHover { inside in if inside { dialog.highlight(gate) } }
        #endif
        .padding(.horizontal, theme.length("row.inset"))
    }
}

/// A gate's switch (on: the agent asks), with a warning symbol before it while it's off, whose tooltip says what the agent
/// does without asking.
struct GateSwitch: View {
    let gate: Gates.Gate
    let asks: Bool
    let flip: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.s + 2) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: theme.typography.points(.menuRow(.detail))))
                .foregroundStyle(theme.warning.fg)
                .pitonTooltip(gate.withoutAsking)
                .opacity(asks ? 0 : 1)
                .accessibilityHidden(asks)
                .accessibilityLabel(gate.withoutAsking)
            Toggle(GatesControl.name(gate), isOn: Binding(get: { asks }, set: { _ in flip() }))
                .labelsHidden()
                .toggleStyle(PitonToggle())
                .fixedSize()
        }
    }
}

extension Gates.Gate {
    var symbol: String {
        switch self {
        case .plan: "list.bullet.clipboard"
        case .submit: "arrow.up.doc"
        case .ship: "shippingbox"
        }
    }

    /// What the gate covers, under its name, as actions: with the title, "Approval needed for Submit: commit, push, and
    /// open PR".
    var covers: String {
        switch self {
        case .plan: "The plan, before implementing it"
        case .submit: "Commit, push, and open PR"
        case .ship: "Merge and clean up"
        }
    }

    /// What the agent does at the gate when it doesn't ask: the warning symbol's tooltip.
    var withoutAsking: String {
        switch self {
        case .plan:
            "The agent approves its own plan and starts implementing, without asking you. An issue labelled for plan approval still waits."
        case .submit: "The agent commits, pushes, and opens the pull request without asking you."
        case .ship: "The agent merges, marks the work Done, and cleans up without asking you."
        }
    }
}
