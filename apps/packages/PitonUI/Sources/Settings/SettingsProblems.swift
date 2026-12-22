import PitonKit
import SwiftUI

extension View {
    /// The last settings change the host refused, as a banner over the settings page shown until the next change
    /// succeeds or the user dismisses it. Around the navigation stack, so the pages pushed in it show it too.
    func settingsProblems(_ store: Store) -> some View {
        modifier(SettingsProblems(store: store))
    }
}

private struct SettingsProblems: ViewModifier {
    let store: Store

    func body(content: Content) -> some View {
        content.environment(
            \.pageProblem,
            store.settingsProblem.map { problem in
                PageProblem(message: "Couldn't change \(problem.key): \(problem.message)") {
                    store.settingsProblem = nil
                }
            })
    }
}
