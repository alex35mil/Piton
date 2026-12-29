import PitonKit
import SwiftUI

/// A prompt box's settings in a sheet, where its row has no room for them (`PromptSettingsButton`): the model and its thinking
/// level, which open the model dialog over the sheet; where a new session runs; and the gates, a switch each. A change applies at
/// once. As tall as its content, and at its full height while the model dialog is open over it, whose lists and search need the
/// room.
struct PromptSettingsSheet: View {
    let store: Store
    let settings: PromptSettings
    let done: () -> Void
    @State private var headHeight: CGFloat = 0
    @State private var contentHeight: CGFloat = 0
    @State private var choosesModel = false
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            PitonPanelHeader {
                Text("Prompt Settings")
                    .font(theme.typography.content(.headline).weight(.semibold))
                    .foregroundStyle(theme.text)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                Button("Done", action: done)
                    .buttonStyle(PitonButton(.ghost, role: .accent))
            }
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                headHeight = $0
            }
            ScrollView {
                VStack(alignment: .leading, spacing: theme.space.l) {
                    model
                    if let place = settings.place { self.place(place) }
                    if let gates = settings.gates { self.gates(gates) }
                }
                .padding(theme.space.l)
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height
                } action: {
                    contentHeight = $0
                }
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .environment(\.surfaceLevel, .base)
        .background(theme.surface(.base).ignoresSafeArea())
        .presentationDetents([fitted, .large], selection: detent)
    }

    private var fitted: PresentationDetent {
        let height = headHeight + contentHeight
        return height > 0 ? .height(height) : .medium
    }

    private var detent: Binding<PresentationDetent> {
        Binding(get: { choosesModel ? .large : fitted }, set: { _ in })
    }

    private var model: some View {
        ModelDialogOpener(store: store, setting: settings.model, placement: .roomier) { model in
            PitonSection {
                PitonSettingRow(
                    ModelMenu.Setting.model.title, symbol: .robot, navigation: model.shown?.model
                ) { model.open(.overview) }
                PitonSettingRow(
                    ModelMenu.Setting.thinking.title, symbol: .system("brain"),
                    navigation: model.shown?.level.map(ModelMenu.title)
                ) { model.open(.list(ModelMenu.Spot(agent: .main, setting: .thinking))) }
            }
            .onChange(of: model.isOpen) { _, open in choosesModel = open }
        }
    }

    private func place(_ place: SessionPlaceSetting) -> some View {
        let runtime = place.runtime.wrappedValue
        return PitonSection {
            PitonSettingRow(
                "Checkout", symbol: .system(SessionPlaceSetting.checkoutSymbol),
                trailing: .select(SettingSelect(selection: place.checkout, options: place.checkouts)))
            PitonSettingRow(
                "Runtime", symbol: .system(runtime.symbol),
                trailing: .select(SettingSelect(selection: place.runtime, options: place.runtimes))
            )
            .symbolRole(runtime.role ?? .quiet)
        }
    }

    private func gates(_ setting: GatesSetting) -> some View {
        PitonSection("Approval Needed For") {
            ForEach(Gates.Gate.allCases, id: \.self) { gate in
                PitonSettingRow(
                    GatesControl.name(gate), description: gate.covers, symbol: .system(gate.symbol),
                    trailing: .control(
                        GateSwitch(gate: gate, asks: setting.gates[gate]) {
                            var gates = setting.gates
                            gates[gate].toggle()
                            setting.change(gates)
                        }))
            }
        }
    }
}
