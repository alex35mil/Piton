import PitonKit
import SwiftUI

extension View {
    /// The last settings change the host refused, as a banner over the settings page shown until the next change
    /// succeeds or the user dismisses it. Around the navigation stack, so the pages pushed in it show it too.
    func settingsProblems(_ store: Store) -> some View {
        modifier(SettingsProblems(store: store))
    }
}

/// Why a configuration file can't be used, first on every page with the host's settings while it can't.
struct SettingsFileError: View {
    let store: Store?
    @Environment(\.theme) private var theme

    var body: some View {
        if let error = store?.daemon?.settingsError {
            VStack(alignment: .leading, spacing: theme.space.s) {
                PitonBanner(error, role: .danger, systemImage: "exclamationmark.triangle")
                Text("The host keeps its last good values until the file is fixed.")
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.dim)
                    // Lined up with the subsections' titles.
                    .padding(.horizontal, theme.space.m)
            }
        }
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
