import PitonKit
import SwiftUI

/// Settings > Workspace's layout: how much a session card shows, and how wide the conversation column gets. The host's
/// (`config.client.toml`, `[layout]`), each written to the device section that's in effect here (every device when none
/// is yet), with its scope at the row's end. Each sits in the subsection the daemon places it in.
struct LayoutChoice: View {
    let store: Store
    @Environment(\.theme) private var theme

    var body: some View {
        if let cards = store.daemon?.setting(.client, LayoutPreferences.sessionCardsKey) {
            PitonSection(placing: cards, store: store) {
                PitonSettingRow(
                    cards, store: store,
                    trailing: .control(
                        PitonSegmented(selection: cardsBinding, options: [(.normal, "Normal"), (.compact, "Compact")])
                            .fixedSize()))
            }
        }
        if let width = store.daemon?.setting(.client, LayoutPreferences.columnMaxWidthKey) {
            PitonSection(placing: width, store: store) {
                PitonSettingRow(width, store: store, trailing: .control(widthControl))
            }
        }
    }

    private var widthControl: some View {
        HStack(spacing: theme.space.s) {
            if isSet {
                Button("Use the default width", systemImage: "arrow.counterclockwise") {
                    write(.null, to: LayoutPreferences.columnMaxWidthKey)
                }
                .buttonStyle(PitonButton(.icon, role: .quiet, size: .s))
                .help("Use the default width")
            }
            PitonStepper(
                "Column Width", value: widthBinding, in: LayoutPreferences.columnMaxWidthRange, step: 20, unit: "pt")
        }
    }

    private var isSet: Bool { store.daemon.flatMap(LayoutPreferences.columnMaxWidth(in:)) != nil }

    /// The host's cards for this device, or the default.
    private var cardsBinding: Binding<SessionCards> {
        Binding(
            get: { LayoutPreferences().sessionCards(store.daemon) },
            set: { write(.string($0.rawValue), to: LayoutPreferences.sessionCardsKey) })
    }

    /// The host's width, or the default the stepper starts from.
    private var widthBinding: Binding<Int> {
        Binding(
            get: { LayoutPreferences().columnMaxWidth(store.daemon) },
            set: { write(.integer(Int64($0)), to: LayoutPreferences.columnMaxWidthKey) })
    }

    private func write(_ value: JSON, to key: String) {
        Task { await store.setClientSetting(key, to: value) }
    }
}
