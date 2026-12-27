import PitonKit
import SwiftUI

@testable import PitonUI

/// A session alone, without the window's sidebar: watched while it's live, as the window does.
private struct LoneSession: View {
    let store: Store
    let session: SessionKey

    private var isLive: Bool { store.entry(session)?.live != nil }

    var body: some View {
        SessionLayout(store: store, session: isLive ? session : nil) {
            SessionView(store: store, session: session)
        }
        .onChange(of: isLive, initial: true) { _, live in
            if live { store.watch(session) }
        }
    }
}

private func list(_ name: String, _ about: String, data: FixtureData = Fixtures.app()) -> Screen {
    struct List: View {
        let store: Store
        @State var selected: SessionScreen? = .session(Fixtures.Session.idle)
        var body: some View { SessionListView(store: store, selected: $selected) }
    }
    return Screen("sessions/\(name)", about, .both(320, 800), data: data) { List(store: $0.store).inAppWindow($0) }
}

private func session(_ name: String, _ about: String, _ key: SessionKey) -> Screen {
    Screen("session/\(name)", about, .both(860, 800)) {
        LoneSession(store: $0.store, session: key).inAppWindow($0)
    }
}

/// The session list, and a session in each of its states.
let sessionScreens: [Screen] = [
    list("list", "Sessions in every state, and the chats"),
    list("empty", "No session yet", data: Fixtures.nothing),
    session("idle", "A finished turn: Markdown, code, a table, tools", Fixtures.Session.idle),
    session("working", "A tool running, and a queued message", Fixtures.Session.working),
    session("empty", "A session with no messages", Fixtures.Session.empty),
    session("stopped", "A stopped session", Fixtures.Session.stopped),
    session("failed", "A first run that failed", Fixtures.Session.failed),
    session("creating", "A session starting", Fixtures.Session.creating),
]

private func question(_ name: String, _ about: String, _ question: JSON) -> Screen {
    Screen("question/\(name)", about, .both(860, 800), data: Fixtures.app(question: question)) {
        LoneSession(store: $0.store, session: Fixtures.Session.asking).inAppWindow($0)
    }
}

/// Every kind of question, over a conversation.
let questionScreens: [Screen] = [
    question("command", "A command to approve, with a rule to save", Fixtures.Questions.command),
    question("changes", "A file's change to approve", Fixtures.Questions.changes),
    question("choice", "One of a few options", Fixtures.Questions.choice),
    question("yes-no", "Yes or no", Fixtures.Questions.yesNo),
    question("text", "A page to open, and a text to paste back", Fixtures.Questions.text),
    question("form", "Every kind of field", Fixtures.Questions.form),
]
