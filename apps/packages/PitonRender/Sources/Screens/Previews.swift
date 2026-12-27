import Foundation
import PitonKit
import SwiftUI
import WebKit

@testable import PitonUI

/// The Mac app's window on a session whose agent showed mockups.
private func window(
    _ name: String, _ about: String, size: ScreenSizes = .mac(1280, 800), data: FixtureData = Fixtures.mockups(),
    steps: [String]
) -> Screen {
    Screen("previews/\(name)", about, size, chrome: .window, data: data, steps: steps) { stage in
        pageRules()
        return RootView(store: stage.store, initialSession: Fixtures.Session.idle)
    }
}

/// This tool has no folder of its own for the compiled rules a page needs.
@MainActor
private func pageRules() {
    let folder = FileManager.default.temporaryDirectory.appending(path: "piton-render-rules")
    PageIsolation.ruleStore = { WKContentRuleListStore(url: folder) }
}

private let open = "key command+r"

/// The Review Panel: what a session's agent showed.
let previewScreens: [Screen] = [
    window("entry", "A mockup in the conversation, not opened yet", steps: []),
    window("beside", "The Review Panel beside the conversation", steps: [open]),
    window("beside-wide", "The same in a wide window", size: .mac(1720, 1000), steps: [open]),
    window("mobile", "A mockup at a phone's size", steps: [open, "key control+command+4"]),
    window("whole", "The Review Panel over the whole window", steps: [open, "key shift+command+return"]),
    window(
        "whole-tablet", "A mockup at a tablet's size, over the whole window",
        steps: [open, "key shift+command+return", "key control+command+3"]),
    window("older", "An older revision, with a newer one to go to", steps: [open, "key control+command+down"]),
    window("narrow", "A window with no room beside the conversation", size: .mac(900, 700), steps: [open]),
    window(
        "gone", "A mockup that isn't kept any more",
        data: {
            var data = Fixtures.mockups()
            data.replies["previews.list"] = ["previews": []]
            return data
        }(), steps: [open]),
    window(
        "failed", "A mockup whose page can't be read",
        data: {
            var data = Fixtures.mockups()
            data.refusals["preview.page"] = "this mockup isn't kept any more"
            return data
        }(), steps: [open]),
    Screen(
        "previews/panel", "The Review Panel alone, over a whole screen", .both(700, 700),
        data: Fixtures.mockups()
    ) { stage in
        pageRules()
        let actions = ActionHandler(store: stage.store)
        let model = PreviewPanelModel(store: stage.store, session: Fixtures.Session.idle, .newest)
        return PreviewPanelView(model: model, covers: true).inAppWindow(stage).environment(actions)
    },
]
