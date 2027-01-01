import PitonKit
import SwiftUI

@testable import PitonUI

private let windowSize = ScreenSizes.mac(1280, 800)

/// The Mac app's window (`RootView`) on `session`.
private func window(
    _ name: String, _ about: String, session: SessionKey? = nil, data: FixtureData = Fixtures.app(),
    steps: [String] = []
) -> Screen {
    Screen("window/\(name)", about, windowSize, chrome: .window, data: data, steps: steps) {
        RootView(store: $0.store, initialSession: session)
    }
}

/// The Mac's whole window, and what opens over it.
let windowScreens: [Screen] = [
    window("idle", "A finished turn, with every widget", session: Fixtures.Session.idle),
    window(
        "focus-sidebar", "The focus moved to the sidebar, and on to a session that isn't open",
        session: Fixtures.Session.idle, steps: ["key control+shift+left", "key up up"]),
    window(
        "focus-shipped", "The focus on a covered card in the sidebar, whose pile \u{2192} expands", session: 63,
        data: Fixtures.shippedTasks, steps: ["key control+shift+left", "key up up"]),
    window(
        "focus-widgets", "The focus moved to the widgets, and one collapsed", session: Fixtures.Session.idle,
        steps: ["key control+shift+right", "key down", "key space"]),
    window("assistant", "The Assistant's button, unread and waiting for the user", data: Fixtures.projects),
    window(
        "filter-projects", "The projects, as \"proj\" is typed over the session list, one checked",
        data: Fixtures.projects,
        steps: ["key option+command+f", "wait 200", "type proj", "wait 200", "key tab", "wait 100"]),
    window(
        "filter-select", "A filter's values narrowed as they're typed, Enter on the first", data: Fixtures.projects,
        steps: ["key option+command+f", "wait 200", "type proj b", "wait 200"]),
    window(
        "filter-value", "A value's name typed: its filter's page, on it", data: Fixtures.projects,
        steps: ["key option+command+f", "wait 200", "type need", "wait 200"]),
    window(
        "filters", "Every filter, from the button", data: Fixtures.projects,
        steps: [
            "key option+command+f", "wait 200", "type stage", "wait 100", "key tab", "key return", "click Filters",
            "wait 200",
        ]),
    window(
        "filters-flags", "The flags' page of the filters", data: Fixtures.projects,
        steps: ["click Filters", "wait 200", "key down", "key down", "key down", "key return", "wait 200"]),
    window("working", "A tool running, and a queued message", session: Fixtures.Session.working),
    window("question", "A question over the prompt box", session: Fixtures.Session.asking),
    window("stopped", "A stopped session", session: Fixtures.Session.stopped),
    window("failed", "A first run that failed", session: Fixtures.Session.failed),
    window("creating", "A session starting", session: Fixtures.Session.creating),
    window("none", "No session selected"),
    window("first", "Nothing started yet", data: Fixtures.nothing),
    window("palette", "The command palette", session: Fixtures.Session.idle, steps: ["key command+p"]),
    window(
        "prompt-expanded", "A long draft in the prompt box, open over the whole window",
        session: Fixtures.Session.working,
        data: Fixtures.longDraft, steps: ["key shift+command+return"]),
    window(
        "prompt-expanded-chat", "The floating panel's prompt box, open over the whole window",
        session: Fixtures.Session.idle, steps: ["key command+j", "key shift+command+return"]),
    window("session-picker", "The session picker", session: Fixtures.Session.idle, steps: ["key command+t"]),
    window(
        "session-picker-stages", "The session picker over sessions in every stage", data: Fixtures.stages,
        steps: ["key command+t"]),
    window("session-actions", "A session's actions", session: Fixtures.Session.idle, steps: ["key command+k"]),
    window(
        "delete-worker", "What deleting a worker takes, with an agent still working in it",
        session: Fixtures.Session.working, data: Fixtures.deletingWorker,
        steps: ["key command+k", "wait 200", "type delete worker", "wait 200", "key return", "wait 400"]),
    window(
        "delete-worker-chat", "What deleting a worker takes whose chat stays in the list",
        session: Fixtures.Session.working, data: Fixtures.deletingUnknownWorker,
        steps: ["key command+k", "wait 200", "type delete worker", "wait 200", "key return", "wait 400"]),
    window("project-picker", "New Session's projects", session: Fixtures.Session.idle, steps: ["key command+n"]),
    window(
        "new-session", "A new session's prompt", session: Fixtures.Session.idle, steps: ["key shift+command+n"]),
    window(
        "new-session-commands", "The commands a new session will have", session: Fixtures.Session.idle,
        steps: ["key shift+command+n", "wait 300", "type /", "wait 300"]),
    window("chat", "The project's chat, floating", session: Fixtures.Session.idle, steps: ["key command+j"]),
    window("explorer", "The checkout's files", session: Fixtures.Session.idle, steps: ["key command+e"]),
    window(
        "file", "A file, over the whole window", session: Fixtures.Session.idle,
        steps: ["key command+e", "type Row.swift", "key return"]),
    window(
        "references", "Files and sessions in messages and the prompt box", session: Fixtures.Session.working,
        data: Fixtures.references),
    window("changes", "The checkout's changes", session: Fixtures.Session.idle, steps: ["key command+d"]),
]
