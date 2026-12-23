import PitonKit
import SwiftUI

/// Keep-awake on/off: while on, the daemon holds the Mac awake whenever sessions are live (idle ones too), so the phone
/// can reach them. The choice is `daemon.keep_awake` in the host's `config.host.toml`. In Settings it's a row with its scope
/// (`setting`); the Mac's menu bar item shows it alone, as a switch with its label.
public struct KeepAwakeToggle: View {
    let store: Store
    /// The setting as the daemon reports it, for Settings' row; nil for the menu bar's switch.
    var setting: Setting?
    @State private var pending: Bool?

    public init(store: Store) {
        self.store = store
    }

    init(store: Store, setting: Setting) {
        self.store = store
        self.setting = setting
    }

    public var body: some View {
        switch setting {
        case .some(let setting):
            // What it's doing now, live, in place of the daemon's description; a compact row's page has both.
            PitonSettingRow(setting, store: store, status: detail, trailing: .control(toggle.labelsHidden()))
        case nil:
            toggle
        }
    }

    private var toggle: some View {
        Toggle(isOn: binding) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Keep Mac Awake")
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
        }
        .toggleStyle(PitonToggle())
        .disabled(store.daemon == nil || pending != nil)
    }

    private var binding: Binding<Bool> {
        Binding(
            get: { pending ?? store.daemon?.keepAwake ?? false },
            set: { on in
                pending = on
                Task {
                    _ = await store.setKeepAwake(on)
                    pending = nil
                }
            })
    }

    /// What it's doing now.
    var detail: String {
        guard let state = store.daemon else { return "Not connected to Piton" }
        switch (state.keepAwake, state.awake) {
        case (true, true): return "Awake for \(state.sessions) session\(state.sessions == 1 ? "" : "s")"
        case (true, false): return "Will stay awake while sessions run"
        case (false, _): return "The Mac may sleep; the phone loses access"
        }
    }
}
