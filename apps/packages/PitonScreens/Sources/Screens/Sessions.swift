import PitonBenchFixture
import SwiftUI

@testable import PitonKit
@testable import PitonUI

/// A session alone, without the window's sidebar: watched while it's live, or from its file while it's stopped, as the
/// window does.
private struct LoneSession: View {
    let store: Store
    let session: SessionKey
    @Environment(ActionHandler.self) private var actions

    private var watched: WatchedConversation? { WatchedConversation(store.entry(session)) }

    /// The session whose widgets show: a live one's.
    private var shown: SessionKey? {
        switch watched?.kind {
        case .live: session
        case .stopped, nil: nil
        }
    }

    var body: some View {
        SessionLayout(store: store, session: shown) {
            SessionView(store: store, session: session)
        }
        .onChange(of: watched, initial: true) { _, watched in
            if let watched { store.watch(watched.session, as: watched.kind) }
        }
        // The window's keys act on the session it shows.
        .onAppear { actions.select(session) }
    }
}

/// A conversation the session list doesn't have, as a search's result opens it.
private struct LonePast: View {
    let store: Store
    let stopped: StoppedConversation

    var body: some View {
        SessionLayout(store: store, session: nil) {
            PastConversationView(
                store: store,
                past: PastConversation(
                    session: Fixtures.Session.past, title: "Name the row's colors", project: .at(Fixtures.project),
                    stopped: stopped))
        }
        .onAppear { store.watch(Fixtures.Session.past, as: .stopped) }
    }
}

private func past(_ name: String, _ about: String, _ stopped: StoppedConversation) -> Screen {
    Screen("session/\(name)", about, .both(860, 800)) {
        LonePast(store: $0.store, stopped: stopped).inAppWindow($0)
    }
}

private func list(
    _ name: String, _ about: String, data: FixtureData = Fixtures.app(), filter: SessionFilter = SessionFilter(),
    selected: SessionKey = Fixtures.Session.idle, steps: [String] = []
) -> Screen {
    struct List: View {
        let store: Store
        let filter: SessionFilter
        let session: SessionKey
        @Environment(ActionHandler.self) private var actions

        var body: some View {
            SessionListView(
                store: store, selected: Binding(get: { actions.selected }, set: { actions.selected = $0 })
            )
            .onAppear {
                actions.select(session)
                actions.sessionFilter.change { $0 = filter }
            }
        }
    }
    return Screen("sessions/\(name)", about, .both(320, 800), data: data, steps: steps) {
        List(store: $0.store, filter: filter, session: selected).inAppWindow($0)
    }
}

private func session(
    _ name: String, _ about: String, _ key: SessionKey, data: FixtureData = Fixtures.app(), steps: [String] = []
) -> Screen {
    Screen("session/\(name)", about, .both(860, 800), data: data, steps: steps) {
        LoneSession(store: $0.store, session: key).inAppWindow($0)
    }
}

/// The list filtered by what needs the user, whose open session was just answered: it keeps its row.
private struct AnsweredInFilter: View {
    let store: Store
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        SessionListView(
            store: store, selected: Binding(get: { actions.selected }, set: { actions.selected = $0 })
        )
        .onAppear {
            actions.sessionFilter.change { $0 = SessionFilter([.agent(.needsInput)]) }
            actions.select(Fixtures.answered.key)
            store.sessions = store.sessions.map { $0.key == Fixtures.answered.key ? Fixtures.answered : $0 }
        }
    }
}

/// The list under its navigation bar, as the iPhone shows it: what scrolls goes under the title and the filter's field.
private struct ListInBar: View {
    let store: Store
    @State private var selected: SessionScreen?

    var body: some View {
        NavigationStack { SessionListView(store: store, selected: $selected) }
    }
}

/// What the filters' button opens in a window with one column, without the sheet around it.
private struct FilterSheet: View {
    let filter: SessionFilter
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        SessionFilterSheet(model: actions.sessionFilter)
            .onAppear {
                actions.sessionFilter.change { $0 = filter }
                actions.sessionFilter.presentation = .sheet
                actions.sessionFilter.toggleDialog()
            }
    }
}

/// The session list, and a session in each of its states.
let sessionScreens: [Screen] = [
    list("list", "Sessions in every state, and the chats"),
    list("empty", "No session yet", data: Fixtures.nothing),
    list("backup-failed", "The day's backup failed", data: Fixtures.backupFailed),
    list("stages", "Every stage, running and stopped, and what keeps its own word", data: Fixtures.stages),
    list("epics", "Epics' chats with their stage, over their groups", data: Fixtures.epics),
    list("epics-compact", "Epics' chats with compact cards", data: Fixtures.compactEpics),
    list("shared-path", "A project's threads whose path another has by now", data: Fixtures.sharedPath, selected: 62),
    list("shipped", "An Epic's shipped Tasks in piles", data: Fixtures.shippedTasks, selected: 63),
    list("shipped-open", "A covered Task's session is open", data: Fixtures.shippedTasks, selected: 61),
    list(
        "shipped-compact", "Compact cards, none covered", data: Fixtures.compactShippedTasks, selected: 63),
    list("stages-long-labels", "The longest status label on every card", data: Fixtures.longLabels.stages),
    list("epics-long-labels", "The longest status label on Epics' chats", data: Fixtures.longLabels.epics),
    Screen("sessions/filter-sheet", "The filters, as their sheet has them", .phone(520), data: Fixtures.projects) {
        stage in
        FilterSheet(filter: SessionFilter([.stage(.ready), .stage(.blocked)])).inAppWindow(stage)
    },
    Screen(
        "sessions/bar", "The list under the iPhone's navigation bar, to scroll", .phone(), data: Fixtures.projects
    ) { ListInBar(store: $0.store).inAppWindow($0) },
    list("projects", "Many projects, the Assistant's button in the window's row", data: Fixtures.projects),
    list(
        "filtered", "What needs the user, an Epic dimmed over a session of it", data: Fixtures.projects,
        filter: SessionFilter([.agent(.needsInput)]), selected: 41),
    Screen(
        "sessions/filtered-kept", "The open session no longer matches, and keeps its row", .both(320, 800),
        data: Fixtures.projects
    ) { AnsweredInFilter(store: $0.store).inAppWindow($0) },
    list(
        "filtered-tags", "Tags of every kind, on several lines", data: Fixtures.projects,
        filter: SessionFilter([
            .project(.init(.at(Fixtures.project))), .project(.init(.at("/Users/me/Projects/billing"))),
            .project(.init(.at("/Users/me/Projects/kiddo"))),
            .stage(.ready), .stage(.blocked), .flag(.none), .draft(.absent), .lastActivity(.thisWeek),
            .lastActivity(.today),
        ]), selected: 44),
    list(
        "filtered-text", "Text found in names, and an Epic's name in what's under it", data: Fixtures.projects,
        selected: 41, steps: ["key option+command+f", "wait 200", "type notif", "wait 200"]),
    list(
        "filtered-nothing", "Nothing matches the values", data: Fixtures.projects,
        filter: SessionFilter([.agent(.failed)]), selected: 41),
    list(
        "filtered-nothing-text", "Nothing matches the text", data: Fixtures.projects,
        selected: 41, steps: ["key option+command+f", "wait 200", "type zebra", "wait 200"]),
    session("idle", "A finished turn: Markdown, code, a table, tools", Fixtures.Session.idle),
    session("working", "A tool running, and a queued message", Fixtures.Session.working),
    session(
        "long-messages", "Long messages of the user's, folded: sent, with long code, and queued",
        Fixtures.Session.working, data: Fixtures.longMessages),
    session(
        "agent-messages", "A message of each kind from other agents", Fixtures.Session.idle,
        data: Fixtures.agentMessages),
    session("empty", "A session with no messages", Fixtures.Session.empty),
    session(
        "commands", "The commands after a /, the third selected", Fixtures.Session.idle,
        steps: ["type /", "wait 300", "key down", "key down"]),
    session(
        "commands-filtered", "The commands matching what's typed", Fixtures.Session.idle,
        steps: ["type /re", "wait 300"]),
    session(
        "commands-loading", "The commands on their way", Fixtures.Session.idle, data: Fixtures.commandsLoading,
        steps: ["type /", "wait 300"]),
    session(
        "commands-failed", "The commands that didn't load", Fixtures.Session.idle, data: Fixtures.commandsFailed,
        steps: ["type /", "wait 300"]),
    session(
        "mentions", "The files and sessions after an @, the second selected", Fixtures.Session.idle,
        steps: ["type Fix @", "wait 300", "key down"]),
    session(
        "mentions-filtered", "The files and sessions matching what's typed", Fixtures.Session.idle,
        steps: ["type Fix @se", "wait 300"]),
    session(
        "references", "Files and sessions in a sent message, a queued one, and the prompt box",
        Fixtures.Session.working,
        data: Fixtures.references),
    session(
        "references-pending", "A message with files and a session on its way", Fixtures.Session.working,
        data: Fixtures.references,
        steps: ["key return", "wait 300"]),
    session(
        "pastes", "Long pastes in a sent message, a queued one, and the prompt box", Fixtures.Session.working,
        data: Fixtures.pastes),
    session(
        "pastes-pending", "A message with long pastes on its way", Fixtures.Session.working, data: Fixtures.pastes,
        steps: ["key return", "wait 300"]),
    session(
        "paste-open", "The paste closest to the caret, opened from the prompt box", Fixtures.Session.working,
        data: Fixtures.pastes, steps: ["key shift+command+e", "wait 300"]),
    session(
        "steer-menu", "Steer's menu: a draft while the agent works", Fixtures.Session.working,
        steps: ["type Check the light theme first", "click More"]),
    session("long-draft", "A long draft in the prompt box", Fixtures.Session.working, data: Fixtures.longDraft),
    session(
        "prompt-expanded", "A long draft in the prompt box, open over the whole window", Fixtures.Session.working,
        data: Fixtures.longDraft, steps: ["key shift+command+return"]),
    session(
        "prompt-expanded-images", "The same with images, the first one selected", Fixtures.Session.working,
        data: Fixtures.longDraftWithImages, steps: ["key shift+command+return", "key shift+command+i"]),
    session(
        "prompt-expanded-commands", "The commands after a / in the expanded prompt, under the line",
        Fixtures.Session.idle,
        steps: ["key shift+command+return", "type /", "wait 300", "key down"]),
    session(
        "prompt-expanded-files", "The files after an @ at a long draft's end in the expanded prompt, beside the line",
        Fixtures.Session.working, data: Fixtures.longDraft,
        steps: ["key shift+command+return", "type  @", "wait 300", "key down"]),
    session("stopped", "A stopped session", Fixtures.Session.stopped),
    session(
        "find", "Find over the prompt box, with matches", Fixtures.Session.idle,
        steps: ["key command+f", "type state", "wait 600"]),
    session(
        "stopped-find", "Find over a stopped session's Resume", Fixtures.Session.stopped,
        steps: ["key command+f", "type state", "wait 600"]),
    past("archived", "A conversation whose worker was deleted", .archived),
    past(
        "file", "A pi file's conversation, which can be resumed",
        .file("/s/old.jsonl", project: ProjectRef.at(Fixtures.project).id, resumable: true)),
    past(
        "file-gone", "A pi file's conversation whose checkout is gone",
        .file("/s/old.jsonl", project: ProjectRef.at(Fixtures.project).id, resumable: false)),
    session("failed", "A first run that failed", Fixtures.Session.failed),
    session("creating", "A session starting", Fixtures.Session.creating),
    session("assistant-creating", "The Assistant starting, in no project", 39, data: Fixtures.assistant(failed: false)),
    session("assistant-failed", "The Assistant's launch failed", 39, data: Fixtures.assistant(failed: true)),
]

/// A new session's prompt, sandboxed or on the host.
private func newSession(
    _ name: String, _ about: String, _ runtime: SessionRuntime, refused: String? = nil, steps: [String] = []
) -> Screen {
    var data = Fixtures.app()
    data.refusals["session.create"] = refused
    return Screen("session/\(name)", about, .both(860, 800), data: data, steps: steps) {
        NewSessionView(
            store: $0.store,
            prompt: NewPrompt(session: NewSession(project: .at(Fixtures.project), runtime: runtime))
        ) { _ in }.inAppWindow($0)
    }
}

/// What the settings button of a prompt box opens, without the sheet around it.
private func promptSettings(_ name: String, _ about: String, place: Bool, gates: Gates?) -> Screen {
    struct Settings: View {
        let store: Store
        let place: Bool
        @State var gates: Gates?
        @State private var checkout = CheckoutChoice.newWorker
        @State private var runtime = SessionRuntime.host
        @State private var choice = ModelChoice.defaults

        var body: some View {
            let models = ModelSetting(
                source: .draft(NewSession(project: .at(Fixtures.project)).target),
                project: ProjectRef.at(Fixtures.project).id,
                choice: choice, choose: { choice = $0.choice })
            ModelListReader(store: store, setting: models) { read in
                PromptSettingsSheet(
                    settings: PromptSettings(
                        model: models,
                        place: place
                            ? SessionPlaceSetting(checkout: $checkout, runtime: $runtime, workers: ["fix-login"])
                            : nil,
                        gates: gates.map { GatesSetting(gates: $0) { now, _ in gates = now } }), models: read, done: {})
            }
        }
    }
    return Screen("session/\(name)", about, .phone(620)) {
        Settings(store: $0.store, place: place, gates: gates).inAppWindow($0)
    }
}

/// A prompt box's settings where its row has no room for them.
let promptSettingsScreens: [Screen] = [
    newSession("new", "A new session's prompt", .sandbox),
    newSession("new-host", "A new session's prompt, on the host", .host),
    newSession(
        "new-refused", "A new session that can't start: why, with its prompt kept", .sandbox,
        refused: "the worker 12-fix-login is gone", steps: ["type Fix the login page", "key return", "wait 400"]),
    promptSettings("settings-new", "A new session's settings, as its sheet has them", place: true, gates: .defaults),
    promptSettings("settings", "A session's settings, as its sheet has them", place: false, gates: .defaults),
    promptSettings("settings-chat", "A chat's settings, as its sheet has them", place: false, gates: nil),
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
    question("agreement", "Another server for the project's token, to allow or not", Fixtures.Questions.agreement),
    question("connection", "A tracker to connect, with what comes in and what's shared", Fixtures.Questions.connection),
]
