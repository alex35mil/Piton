import PitonScreens
import SwiftUI

/// Piton Screens: Piton's screens in prepared states, to look at and use in a Simulator (`mise run apps:screens`). For
/// development only.
@main
struct ScreensApp: App {
    var body: some Scene {
        WindowGroup { PreparedScreens() }
    }
}
