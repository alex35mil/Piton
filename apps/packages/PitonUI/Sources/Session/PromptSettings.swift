import PitonKit
import SwiftUI

/// What a prompt box sets besides its text: its row of controls draws all of it (`PromptSettingsRow`), or, where there's
/// little room, one button that opens a sheet with it (`PromptSettingsButton`).
struct PromptSettings {
    let model: ModelSetting
    /// Where a session not created yet runs; nil for anything else, which runs somewhere already.
    var place: SessionPlaceSetting?
    /// Nil where no work waits for them (the Assistant's chat, a project's, a failed first run).
    var gates: GatesSetting?
}

/// Where a new session runs: its checkout, and sandbox or host.
struct SessionPlaceSetting {
    let checkout: Binding<CheckoutChoice>
    let runtime: Binding<SessionRuntime>
    /// The project's workers, by name.
    let workers: [String]

    /// A new worker (the default), the source checkout, or an existing worker.
    var checkouts: [(CheckoutChoice, String)] {
        [(.newWorker, "New worker"), (.source, "Source")] + workers.map { (.worker($0), $0) }
    }

    var runtimes: [(SessionRuntime, String)] { [(.sandbox, "Sandbox"), (.host, "Host")] }

    static let checkoutSymbol = "arrow.triangle.branch"
}

extension SessionRuntime {
    var symbol: String {
        switch self {
        case .sandbox: "lock.shield"
        case .host: "exclamationmark.shield"
        }
    }

    /// Host is in the warning color, the one setting that isn't neutral: it's a choice to notice.
    var role: Role? {
        switch self {
        case .sandbox: nil
        case .host: .warning
        }
    }
}

/// How a prompt box's controls are laid out.
enum PromptControlsLayout: Equatable {
    /// Every setting on the row, at the theme's height (`prompt.control.height`).
    case row
    /// The settings behind one button, and every button big enough to touch, apart from its neighbors: an iPhone's.
    case touch

    /// A box `width` wide; nil until it's measured. The iPad has the iPhone's where its box is as narrow as one's: beside other
    /// apps, or beside the Review Panel.
    init(device: ClientDevice, width: CGFloat?) {
        switch device {
        case .mac: self = .row
        case .iphone: self = .touch
        case .ipad: self = (width ?? .infinity) <= Self.widestPhone ? .touch : .row
        }
    }

    /// The widest iPhone, held upright.
    private static let widestPhone: CGFloat = 440
    /// The least a button may be to be touched reliably, across and down.
    static let leastTouch: CGFloat = 44

    /// Between two neighbors.
    @MainActor func spacing(_ theme: Theme) -> CGFloat {
        switch self {
        case .row: theme.space.xs
        case .touch: theme.space.s
        }
    }

    /// Every button's height, and a square one's width.
    @MainActor func height(_ theme: Theme) -> CGFloat {
        let height = theme.length("prompt.control.height")
        return switch self {
        case .row: height
        case .touch: max(height, Self.leastTouch)
        }
    }

    /// At each side of a button's label: on touch about the room a symbol has in its square, so the two look alike.
    @MainActor func labelPadding(_ theme: Theme) -> CGFloat {
        switch self {
        case .row: theme.space.s
        case .touch: theme.space.l
        }
    }
}

extension EnvironmentValues {
    /// The layout of the prompt box's controls a view is among.
    @Entry var promptControlsLayout = PromptControlsLayout.row
}

/// A prompt box's settings as its layout draws them.
struct PromptSettingsControls: View {
    let store: Store
    let settings: PromptSettings
    @Environment(\.promptControlsLayout) private var layout

    var body: some View {
        switch layout {
        case .row: PromptSettingsRow(store: store, settings: settings)
        case .touch: PromptSettingsButton(store: store, settings: settings)
        }
    }
}

/// Every setting as a control of its own.
private struct PromptSettingsRow: View {
    let store: Store
    let settings: PromptSettings
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        ModelControls(store: store, setting: settings.model)
        if let place = settings.place {
            let runtime = place.runtime.wrappedValue
            PitonSelect(
                selection: place.checkout, options: place.checkouts, look: .prompt(role: nil),
                icon: .system(SessionPlaceSetting.checkoutSymbol), opening: actions.promptRequests.checkout)
            PitonSelect(
                selection: place.runtime, options: place.runtimes, look: .prompt(role: runtime.role),
                icon: .system(runtime.symbol), opening: actions.promptRequests.runtime)
        }
        if let gates = settings.gates { GatesControl(setting: gates) }
    }
}

/// The settings behind one button, which names Main's model and level (`Opus · High`) and opens the sheet with all of them
/// (`PromptSettingsSheet`). A new session's on the host says so, in the warning color. The keys that open a setting's menu open it
/// here, beside the button, without the sheet.
private struct PromptSettingsButton: View {
    let store: Store
    let settings: PromptSettings
    /// The sheet's, on the window's modal stack while it's open.
    @State private var sheet = UUID()
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme

    var body: some View {
        ModelDialogOpener(store: store, setting: settings.model, placement: .side(.above)) { model in
            opensPlace(opensGates(button(model)))
                .sheet(isPresented: Binding(get: { isOpen }, set: { if !$0 { close() } })) {
                    PromptSettingsSheet(settings: settings, models: model.read, done: close)
                        .windowMenus(isFront: true)
                        .environment(\.inModal, sheet)
                        .modalKeys()
                }
                // Read before the sheet needs it: a live session's state names its model, not what else there is.
                .task(id: settings.model.source) { _ = model.read.ask(false) }
        }
        .modalDismissal(isPresented: isOpen, id: sheet, close: close)
        // Its box went (the session ended): so did its sheet.
        .onDisappear(perform: close)
    }

    private var isOpen: Bool { actions.promptSettingsSheet == sheet }

    private func close() {
        guard isOpen else { return }
        // What's open over it goes with it.
        actions.menu = nil
        actions.promptSettingsSheet = nil
    }

    private func button(_ model: ModelTrigger) -> some View {
        let role = settings.place?.runtime.wrappedValue.role
        return Button {
            actions.menu = nil
            // One that failed is asked for again.
            _ = model.read.ask(false)
            actions.promptSettingsSheet = sheet
        } label: {
            HStack(spacing: theme.space.s) {
                Image(systemName: role == nil ? "slider.horizontal.3" : SessionRuntime.host.symbol).opacity(0.7)
                if let text = text(model.shown) {
                    Text(text).truncationMode(.middle)
                } else {
                    PitonSpinner(.inline, tone: .muted, label: "Loading")
                }
            }
        }
        .buttonStyle(PitonButton(prompt: .label, tone: role.map { .role($0) } ?? .neutral))
        .accessibilityLabel("Prompt settings")
        .accessibilityValue(text(model.shown) ?? "")
    }

    private func text(_ model: ModelMenu.Shown?) -> String? {
        guard let model else { return nil }
        return switch settings.place?.runtime.wrappedValue {
        case .host?: "Host · \(model.shortLabel)"
        case .sandbox?, nil: model.shortLabel
        }
    }

    @ViewBuilder private func opensGates(_ content: some View) -> some View {
        if let gates = settings.gates {
            GatesDialogOpener(setting: gates) { _, _ in content }
        } else {
            content
        }
    }

    @ViewBuilder private func opensPlace(_ content: some View) -> some View {
        if let place = settings.place {
            SelectOpener(
                selection: place.checkout,
                options: .given(place.checkouts.map { SelectOption(value: $0.0, title: $0.1) }),
                opening: actions.promptRequests.checkout
            ) { _, _ in
                SelectOpener(
                    selection: place.runtime,
                    options: .given(place.runtimes.map { SelectOption(value: $0.0, title: $0.1) }),
                    opening: actions.promptRequests.runtime
                ) { _, _ in content }
            }
        } else {
            content
        }
    }
}
