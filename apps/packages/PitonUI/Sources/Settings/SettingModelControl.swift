import PitonKit
import SwiftUI

/// The model control on a settings row: the prompt box's (`ModelControls`), over models kept in the host's files. The
/// Models setting's picks a profile by name or models of its own; a profile's edits what it sets.
struct SettingModelControl: View {
    let store: Store
    let source: ModelSource.ModelSettings
    let choice: ModelChoice
    /// The profile the setting names.
    var profile: String?
    let save: (ModelPick) -> Void

    /// What a compact row shows for it.
    var summary: String { ModelMenu.settingLabel(choice, profile: profile, names: store.modelNames) }

    var body: some View {
        ModelControls(
            store: store,
            setting: ModelSetting(
                source: .settings(source), project: nil, choice: choice, profile: profile, choose: save))
    }
}

extension SettingModelControl {
    /// The Models setting's.
    init(_ setting: Setting, store: Store, save: @escaping (JSON) -> Void) {
        let models = SettingModels(setting.value)
        self.init(
            store: store, source: .defaults, choice: models?.choice ?? .defaults, profile: models?.profile,
            save: { pick in
                switch pick {
                case .models(let choice, _): save(SettingModels.own(choice).json)
                case .profile(let name, let choice): save(SettingModels.profile(name: name, choice: choice).json)
                }
            })
    }
}
