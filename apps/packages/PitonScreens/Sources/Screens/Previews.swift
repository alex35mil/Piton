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
        // The panel follows what the agent shows while its user is there.
        stage.store.presence.use = .active
        return RootView(store: stage.store, initialSession: Fixtures.Session.idle)
    }
}

/// This tool has no folder of its own for the compiled rules a page needs.
@MainActor
private func pageRules() {
    let folder = FileManager.default.temporaryDirectory.appending(path: "piton-screens-rules")
    PageIsolation.ruleStore = { WKContentRuleListStore(url: folder) }
}

private let open = "key command+r"
private let comment = "key control+command+c"
/// The keys from the page's start to its Edit button.
private let toEdit = Array(repeating: "key down", count: 5) + ["wait 300"]
private let drafts = Fixtures.mockups(comments: Fixtures.Mockups.drafts)
private let grouped = Fixtures.mockups(comments: Fixtures.Mockups.grouped, revisions: 4)
private let answered = Fixtures.mockups(comments: Fixtures.Mockups.answered)

/// Mockups whose request of `type` is never answered.
private func waiting(for type: String) -> FixtureData {
    var data = Fixtures.mockups()
    data.held = [type]
    return data
}

/// The Review Panel: what a session's agent showed.
let previewScreens: [Screen] = [
    window(
        "app", "The whole app on such a session, for a Simulator (a render's phone is the Mac's split view)",
        size: .both(1376, 1032), data: grouped,
        steps: []),
    window("entry", "A mockup in the conversation, not opened yet", steps: []),
    window("beside", "The Review Panel beside the conversation", steps: [open]),
    window("beside-wide", "The same in a wide window", size: .mac(2300, 1100), steps: [open]),
    window(
        "beside-no-sidebar", "The same with the sidebar hidden", steps: ["click Toggle Sidebar", "wait 400", open]),
    window(
        "put-away", "A window made too narrow for the panel beside the conversation",
        steps: [open, "resize 1100x800", "wait 400"]),
    window("mobile", "A mockup at a phone's size", steps: [open, "key control+command+4"]),
    window("whole", "The Review Panel over the whole window", steps: [open, "key shift+command+return"]),
    window(
        "whole-tablet", "A mockup at a tablet's size, over the whole window",
        steps: [open, "key shift+command+return", "key control+command+3"]),
    window("older", "An older revision, with a newer one to go to", steps: [open, "key control+command+down"]),
    window(
        "arrived", "Comments sent, and the panel went on to the revision that answers them",
        data: Fixtures.answeringMockups(),
        steps: [
            open, "key control+command+right", "wait 600", "key control+shift+right", "wait 200", "key command+return",
            "wait 900",
        ]),
    window("narrow", "Opened in a window with no room beside the conversation", size: .mac(900, 700), steps: [open]),
    window(
        "loading", "The mockups take long to come", data: waiting(for: "previews.list"), steps: [open, "wait 900"]),
    window(
        "loading-page", "The shown mockup's page takes long to come", data: waiting(for: "preview.page"),
        steps: [open, "wait 900"]),
    window(
        "loading-narrow", "The mockups take long to come, in a window with no room beside the conversation",
        size: .mac(900, 700), data: waiting(for: "previews.list"), steps: [open, "wait 900"]),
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
    window(
        "comment-choose", "Comment mode, with a part chosen by the keys",
        steps: [open, "wait 600", comment] + toEdit),
    window(
        "comment-write", "A comment being written",
        steps: [
            open, "wait 600", comment,
        ] + toEdit + ["key return", "wait 400", "type Make this the filled button", "wait 700"]),
    window("comments", "Two unsent comments, with their pins", data: drafts, steps: [open, "wait 600"]),
    window(
        "comments-folded", "The same, the list folded", data: drafts,
        steps: [open, "wait 600", "key control+command+l"]),
    window(
        "comments-mobile", "The same at a phone's size", data: drafts,
        steps: [open, "key control+command+4", "wait 600"]),
    window(
        "comments-answered", "Comments on an earlier revision, and what the agent did", data: answered,
        steps: [open, "wait 600"]),
    window(
        "comments-groups", "Comments of four revisions, seen from the newest", size: .mac(1280, 1000), data: grouped,
        steps: [open, "wait 600"]),
    window(
        "comments-older", "The same, seen from an older revision", size: .mac(1280, 1000), data: grouped,
        steps: [open, "wait 600", "key control+command+down", "key control+command+down", "wait 600"]),
    window(
        "comments-beside", "Comments beside the page, in a wide window", size: .mac(2300, 1100), data: grouped,
        steps: [open, "wait 600"]),
    window(
        "comments-whole", "Comments beside the page, over the whole window", size: .mac(1440, 900), data: grouped,
        steps: [open, "key shift+command+return", "wait 600"]),
    window(
        "focus-mockup", "The focus moved from the prompt box to a mockup at a wide screen's size",
        steps: [open, "key control+command+2", "wait 600", "key control+shift+right", "wait 200"]),
    window(
        "focus-comments", "The focus moved on to the comments, and to one of them", data: drafts,
        steps: [open, "wait 600", "key control+shift+right", "wait 200", "key down", "wait 400"]),
    window(
        "comments-write-beside", "A comment written beside the page", size: .mac(2300, 1100), data: grouped,
        steps: [open, "wait 600", comment] + toEdit + ["key return", "wait 400", "type Bigger", "wait 700"]),
    window(
        "comments-narrow", "Comments in a window with no room beside the conversation", size: .mac(900, 700),
        data: grouped, steps: [open, "wait 600"]),
    window(
        "pick-card", "The agent waits for a variant to be picked: the question's card",
        data: Fixtures.mockups(pick: true), steps: []),
    window(
        "pick", "The same in the open panel, with unsent comments",
        data: Fixtures.mockups(comments: Fixtures.Mockups.drafts, pick: true), steps: [open, "wait 600"]),
    Screen(
        "previews/panel-comments", "The Review Panel alone, a pick and comments", .both(700, 700),
        data: Fixtures.mockups(comments: Fixtures.Mockups.answered, pick: true)
    ) { stage in
        pageRules()
        let actions = ActionHandler(store: stage.store)
        let model = PreviewPanelModel(store: stage.store, session: Fixtures.Session.idle, .newest)
        return PreviewPanelView(model: model, covers: true).inAppWindow(stage).environment(actions)
            // The pick is its session's question.
            .onAppear { stage.store.watch(Fixtures.Session.idle) }
    },
    Screen(
        "previews/panel-groups", "The Review Panel alone, comments in groups", .both(700, 900), data: grouped
    ) { stage in
        pageRules()
        let actions = ActionHandler(store: stage.store)
        let model = PreviewPanelModel(store: stage.store, session: Fixtures.Session.idle, .newest)
        return PreviewPanelView(model: model, covers: true).inAppWindow(stage).environment(actions)
    },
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
