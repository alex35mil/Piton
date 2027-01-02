import Foundation

@testable import PitonBenchFixture
@testable import PitonKit

/// The data screens are drawn from: a project with a few sessions, as the daemon sends them. The lines whose shape the daemon
/// decides alone (its settings, a session's context, questions) are PitonKit's protocol fixtures, which the daemon's own
/// tests write; the rest is written here, and a line the app can't read fails the picture.
enum Fixtures {
    static let project = "/Users/me/Projects/app"
    private static let now = Int64(Date().timeIntervalSince1970 * 1000)
    private static func ago(minutes: Int64) -> JSON { .integer(now - minutes * 60_000) }

    /// One of PitonKit's protocol fixtures.
    static func file(_ name: String) -> JSON {
        #if os(macOS)
            let folder = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                .appending(path: "../../../PitonKit/Tests/Fixtures")
        #else
            // An app in the Simulator can't read the checkout: Piton Screens bundles them.
            let folder = Bundle.main.bundleURL.appending(path: "Fixtures")
        #endif
        let url = folder.appending(path: name)
        do {
            return try JSONDecoder().decode(JSON.self, from: Data(contentsOf: url))
        } catch {
            preconditionFailure("the protocol fixture \(name) can't be read: \(error)")
        }
    }

    // MARK: The app

    /// The sessions of `app()`, by what they're for.
    enum Session {
        static let idle: SessionKey = 21
        static let working: SessionKey = 22
        static let asking: SessionKey = 23
        static let empty: SessionKey = 24
        static let stopped: SessionKey = 25
        static let failed: SessionKey = 26
        static let creating: SessionKey = 27
        /// One the session list doesn't have: its worker was deleted, or it's a pi file of no session.
        static let past: SessionKey = 28
    }

    /// `app()`, whose idle session's agent showed two mockups, one in two revisions. `unseen`: the newest wasn't opened yet;
    /// `comments`: the user's on the settings page, which has `revisions`; `pick`: the agent waits for one of its variants.
    static func mockups(
        unseen: Bool = true, comments: JSON = [], revisions: Int64 = 2, pick: Bool = false
    ) -> FixtureData {
        var data = app()
        if case .object(var list) = data.sessions, case .array(let sessions)? = list["sessions"] {
            list["sessions"] = .array(
                sessions.map { session in
                    guard case .object(var fields) = session, session["key"] == .integer(Int64(Session.idle)) else {
                        return session
                    }
                    fields["previews"] = [
                        "newest": ["preview": 1, "revision": .integer(revisions)], "unseen": .bool(unseen),
                        "changes": 0,
                    ]
                    return .object(fields)
                })
            data.sessions = .object(list)
        }
        data.watched[Session.idle] = [
            pick
                ? snapshot(
                    Session.idle, "Keep the reading spot", .needsInput, Conversation.mockup,
                    state: ["question": Mockups.pick, "run": ["verb": "Cooking spaghetti", "doing": .null]])
                : snapshot(Session.idle, "Keep the reading spot", .idle, Conversation.mockup),
            context,
        ]
        data.replies["previews.list"] = ["previews": Mockups.previews(comments, revisions: revisions)]
        data.pages = Mockups.pages
        return data
    }

    /// `mockups()` with two drafts; sent, the agent answers them with a third revision.
    static func answeringMockups() -> FixtureData {
        var data = mockups(comments: Mockups.drafts)
        let next = mockups(comments: Mockups.draftsAnswered, revisions: 3)
        data.answered = next.replies["previews.list"].map { .init(sessions: next.sessions, previews: $0) }
        return data
    }

    /// Everything a window shows: every session of `Session`, two chats, and answers for what the pickers and the explorer
    /// ask. `question` is the one the asking session waits with.
    static func app(question: JSON = Questions.command) -> FixtureData {
        FixtureData(
            daemon: daemon, sessions: sessions,
            drafts: [
                boxDraft("first-26", in: Session.failed, "/task #12 Fix login"),
                boxDraft("first-27", in: Session.creating, "Draw the diff in two columns."),
            ],
            watched: [
                Session.idle: [snapshot(Session.idle, "Keep the reading spot", .idle, Conversation.finished), context],
                Session.working: [
                    snapshot(
                        Session.working, "Paint titles by state", .working, Conversation.running,
                        state: [
                            "run": ["verb": "Cooking spaghetti", "doing": ["type": "tool", "name": "bash"]],
                            "queue": [
                                "messages": [
                                    [
                                        "id": 1, "lane": "follow_up", "text": "Then check the light theme too.",
                                        "images": [], "state": "waiting", "sendable": true,
                                    ]
                                ]
                            ],
                        ])
                ],
                Session.asking: [
                    snapshot(
                        Session.asking, "Run the host suites", .needsInput, Conversation.finished,
                        state: ["question": question, "run": ["verb": "Cooking spaghetti", "doing": .null]])
                ],
                Session.empty: [snapshot(Session.empty, "New thread", .idle, [])],
                Session.stopped: [read(Session.stopped, Conversation.finished)],
                Session.past: [read(Session.past, Conversation.finished)],
            ],
            replies: replies)
    }

    /// `app`, with long messages of the user's in the working session: sent, one of them with long code, and queued.
    static let longMessages: FixtureData = {
        var data = app()
        data.watched[Session.working] = [
            snapshot(
                Session.working, "Paint titles by state", .working, Conversation.long,
                state: [
                    "run": ["verb": "Cooking spaghetti", "doing": .null],
                    "queue": [
                        "messages": [
                            [
                                "id": 1, "lane": "follow_up", "text": .string(Conversation.notes), "images": [],
                                "state": "waiting", "sendable": true,
                            ]
                        ]
                    ],
                ])
        ]
        return data
    }()

    /// `app`, with messages from other agents in the idle session, one of each kind.
    static let agentMessages: FixtureData = {
        var data = app()
        data.watched[Session.idle] = [
            snapshot(Session.idle, "Keep the reading spot", .idle, Conversation.agentMessages), context,
        ]
        return data
    }()

    /// A session in each stage, its agent running and stopped, and the states that keep their own word whatever the stage.
    static let stages: FixtureData = {
        var data = nothing
        let live: [(String, SessionStatus)] = [("runs", .working), ("stopped", .idle)]
        let shown = [WorkStage.starting, .planning, .implementing, .blocked, .ready, .shipped, .canceled].flatMap {
            stage in
            live.compactMap { agent, status -> (String, [String: JSON])? in
                // The daemon never sends Blocked, Ready, Shipped, or Canceled while the agent runs.
                if [.blocked, .ready, .shipped, .canceled].contains(stage), status == .working { return nil }
                // Starting is only a run's.
                if stage == .starting, status == .idle { return nil }
                return (
                    "\(stage.rawValue.capitalized), the agent \(agent)",
                    Self.live(status, ["stage": .string(stage.rawValue)])
                )
            }
        }
        let own: [(String, [String: JSON])] = [
            ("Planning, with a question", Self.live(.needsInput, ["stage": "planning"])),
            ("Implementing, being stopped", Self.live(.stopping, ["stage": "implementing"])),
            ("Ready, no pi runs", ["state": "stopped", "stage": "ready"]),
            ("Blocked, no pi runs", ["state": "stopped", "stage": "blocked"]),
            ("Ready or no workflow, the agent runs", Self.live(.working)),
            ("No workflow, the agent stopped", Self.live(.idle)),
        ]
        data.sessions = [
            "type": "sessions", "groups": [],
            "sessions": .array(
                (shown + own).enumerated().map { n, card in
                    session(SessionKey(40 + n), card.0, minutes: Int64(n), card.1)
                }),
        ]
        return data
    }()

    /// `app`, with files and sessions referenced in the working session: in a sent message, a queued one, and the prompt box's draft. What's
    /// sent there stays on its way.
    static let references = referring(
        Conversation.references, queued: "Then \(Conversation.tests.written).", of: [Conversation.tests],
        draft: MessageText([
            .text("Is "), .reference(Conversation.row.reference), .text(" the only one that needs "),
            .reference(Conversation.tests.reference), .text("? Ask "),
            .reference(Conversation.settings.reference), .text("."),
        ]))

    /// `app`, with long pastes in the same places: code and text in a sent message, text in a queued one, and both in the draft.
    static let pastes = referring(
        Conversation.pastes, queued: "Same here:\n\(Conversation.pastedLog.written)", of: [Conversation.pastedLog],
        draft: MessageText([
            .text("This fails: "), .reference(Conversation.pastedLog.reference), .text(" since "),
            .reference(Conversation.pastedCode.reference), .text(" changed."),
        ]))

    private static func referring(
        _ items: [JSON], queued: String, of references: [WrittenReference], draft: MessageText
    ) -> FixtureData {
        var data = app()
        data.watched[Session.working] = [
            snapshot(
                Session.working, "Paint titles by state", .working, items,
                state: [
                    "run": ["verb": "Cooking spaghetti", "doing": .null],
                    "queue": [
                        "messages": [
                            [
                                "id": 1, "lane": "follow_up", "text": .string(queued),
                                "references": .array(references.map(\.json)), "images": [], "state": "waiting",
                                "sendable": true,
                            ]
                        ]
                    ],
                ])
        ]
        type(draft, into: &data)
        data.held.insert("session.send")
        return data
    }

    /// `app`, with a long draft in the working session's prompt box.
    static let longDraft = draft([:])

    /// `app`, with what deleting the working session's worker takes: files its agent goes on changing, and a stash.
    static let deletingWorker: FixtureData = {
        var data = app()
        data.replies["worker.delete_check"] = [
            "state": "ready",
            "worker": ["name": "title-colors", "path": "/Users/me/app.workers/title-colors", "label": "Title colors"],
            "sessions": [
                [
                    "key": .integer(Int64(Session.working)), "title": "Paint titles by state", "now": "working",
                    "fate": "archived", "unsent": false,
                ],
                ["key": 90, "title": "Name the colors", "now": "stopped", "fate": "removed", "unsent": true],
            ],
            "leftovers": [
                "changes": [
                    "state": "listed", "total": 2,
                    "first": [
                        ["path": "Sources/SessionList/Row.swift", "change": "changed"],
                        ["path": "notes.md", "change": "new"],
                    ],
                ],
                "commits": [
                    "state": "listed", "total": 1,
                    "first": [["hash": "a328e06", "subject": "stash: WIP on main: first colors"]],
                ],
            ],
            "children": [], "seen": [:],
        ]
        return data
    }()

    /// `app`, with what deleting a worker that Piton has no record of takes: a chat runs in it, and stays in the list.
    static let deletingUnknownWorker: FixtureData = {
        var data = app()
        data.replies["worker.delete_check"] = [
            "state": "ready",
            "worker": ["name": "title-colors", "path": "/Users/me/app.workers/title-colors", "label": "Title colors"],
            "chat": ["chat": 3, "name": "Epic: Session list", "now": "idle", "fate": "stays"],
            "sessions": [
                [
                    "key": .integer(Int64(Session.working)), "title": "Paint titles by state", "now": "idle",
                    "fate": "archived", "unsent": false,
                ]
            ],
            "leftovers": [
                "changes": ["state": "listed", "total": 0, "first": []],
                "commits": ["state": "listed", "total": 0, "first": []],
            ],
            "children": [], "seen": [:],
        ]
        return data
    }()

    /// `longDraft`, with two images: their data isn't there, so they're empty tiles.
    static let longDraftWithImages = draft([
        "images": [
            ["id": "a", "mime_type": "image/png", "size": 1], ["id": "b", "mime_type": "image/png", "size": 1],
        ]
    ])

    /// `app`, with a long draft in the working session's prompt box, and `fields` in it.
    private static func draft(_ fields: [String: JSON]) -> FixtureData {
        var data = app()
        type(MessageText(Conversation.notes), fields, into: &data)
        // Nothing to draw, rather than a request with no answer.
        data.held.insert("draft.image")
        return data
    }

    /// Puts a draft in the working session's prompt box, which the list marks.
    private static func type(_ text: MessageText, _ fields: [String: JSON] = [:], into data: inout FixtureData) {
        guard case .object(var line) = data.sessions, let sessions = line["sessions"]?.array else {
            preconditionFailure("the sessions line has no sessions")
        }
        line["sessions"] = .array(
            sessions.map { session in
                guard case .object(var entry) = session, entry["key"] == .integer(Int64(Session.working)) else {
                    return session
                }
                entry["draft"] = true
                return .object(entry)
            })
        data.sessions = .object(line)
        data.drafts.append(boxDraft("box-22", in: Session.working, text, fields))
    }

    /// A draft in `session`'s prompt box.
    private static func boxDraft(
        _ key: String, in session: SessionKey, _ text: MessageText, _ fields: [String: JSON] = [:]
    ) -> JSON {
        let draft: [String: JSON] = [
            "key": .string(key), "text": text.json, "updated_at": 4,
            "target": ["kind": "session", "session": .integer(Int64(session))],
        ]
        return .object(draft.merging(fields) { $1 })
    }

    /// A Piton nothing was started in.
    static var nothing: FixtureData {
        FixtureData(
            daemon: daemon,
            sessions: ["type": "sessions", "sessions": [], "groups": []],
            replies: replies)
    }

    /// The host is still looking the commands up.
    static let commandsLoading: FixtureData = {
        var data = app()
        data.held.insert("commands.list")
        return data
    }()

    /// The host couldn't look them up.
    static let commandsFailed: FixtureData = {
        var data = app()
        data.refusals["commands.list"] = "node isn't on pi's PATH"
        return data
    }()

    /// The daemon's own state, with Piton's default shortcuts.
    static let daemon: JSON = {
        guard case .object(var line) = file("daemon.json"), case .object(var state)? = line["state"] else {
            preconditionFailure("daemon.json isn't a daemon line")
        }
        state["keyboard_shortcuts"] = []
        state["backup_problem"] = .null
        state["status_labels"] = statusLabels()
        state["settings"] = .array(settings(state["settings"]?.array ?? []))
        line["state"] = .object(state)
        return .object(line)
    }()

    /// The day's backup failed.
    static let backupFailed: FixtureData = {
        var data = app()
        if case .object(var line) = data.daemon, case .object(var state)? = line["state"] {
            state["backup_problem"] =
                "Today's backup in /Volumes/Backup failed: the folder isn't there. The last one there is from 2027-01-01"
            line["state"] = .object(state)
            data.daemon = .object(line)
        }
        return data
    }()

    /// Piton's word for each status, or `all` for every one.
    private static func statusLabels(all: String? = nil) -> JSON {
        let own = [
            "starting": "Starting", "planning": "Planning", "implementing": "Implementing",
            "blocked": "Blocked", "ready": "Ready", "shipped": "Shipped", "canceled": "Canceled", "working": "Working",
            "idle": "Idle",
            "needs_input": "Needs input",
            "stopping": "Stopping", "stopped": "Stopped",
        ]
        return .object(own.mapValues { .string(all ?? $0) })
    }

    /// `stages` and `epics`, with the longest label the host takes for every status.
    static let longLabels: (stages: FixtureData, epics: FixtureData) = {
        func labeled(_ data: FixtureData) -> FixtureData {
            var data = data
            if case .object(var line) = data.daemon, case .object(var state)? = line["state"] {
                state["status_labels"] = statusLabels(all: "Waiting for a review")
                line["state"] = .object(state)
                data.daemon = .object(line)
            }
            return data
        }
        return (labeled(stages), labeled(epics))
    }()

    /// `epics` and `shippedTasks` with compact session cards.
    static let compactEpics = compact(epics)
    static let compactShippedTasks = compact(shippedTasks)

    private static func compact(_ data: FixtureData) -> FixtureData {
        var data = data
        guard case .object(var line) = data.daemon, case .object(var state)? = line["state"],
            let settings = state["settings"]?.array, case .object(var cards)? = settings.first
        else { preconditionFailure("the fixture's daemon has no settings") }
        cards["key"] = .string(LayoutPreferences.sessionCardsKey)
        cards["scope"] = "client"
        cards["value"] = "compact"
        state["settings"] = .array(
            settings.filter { $0["key"]?.string != LayoutPreferences.sessionCardsKey } + [.object(cards)])
        line["state"] = .object(state)
        data.daemon = .object(line)
        return data
    }

    /// Epics' chats heading their groups: running, stopped, flagged, shipped, and one that never ran.
    static let epics: FixtureData = {
        var data = nothing
        let epics: [(String, [String: JSON])] = [
            ("Rework the login, end to end, on every platform", Self.live(.working, ["stage": "implementing"])),
            ("Speed up search", ["state": "stopped", "stage": "implementing"]),
            (
                "Share the importer",
                Self.live(
                    .idle,
                    [
                        "stage": "blocked",
                        "flag": [
                            "key": "needs_review", "note": "Test each public-facing feature",
                            "kind": ["name": "Needs Review", "color": "purple", "priority": "normal"], "at": 1,
                        ],
                    ])
            ),
            ("Move the docs", Self.live(.idle, ["stage": "shipped"])),
            ("Never ran", [:]),
        ]
        func item(_ n: Int) -> [String: JSON] {
            [
                "id": .string("github:me/app#\(10 + n)"), "reference": .string("#\(10 + n)"),
                "title": .string(epics[n].0),
            ]
        }
        data.sessions = [
            "type": "sessions",
            "groups": .array(
                epics.indices.map { n in
                    [
                        "parent": .object(item(n).merging(["kind": "epic"]) { $1 }), "chat": .integer(Int64(10 + n)),
                        "created_at": ago(minutes: Int64(n)),
                        "children": [["kind": "session", "session": .integer(Int64(60 + n))]],
                    ]
                }),
            "chats": .array(
                epics.enumerated().map { n, epic in
                    let chat: [String: JSON] = [
                        "chat": .integer(Int64(10 + n)), "name": .string(epic.0), "parent": "epic", "favorite": false,
                        "subject": [
                            "kind": "parent", "project": ProjectRef.at(project).json, "item": .object(item(n)),
                        ],
                        "gates": ["plan": false, "submit": false, "ship": true],
                        "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
                    ]
                    let own: [String: JSON] =
                        epic.1.isEmpty
                        ? [:]
                        : [
                            "message_at": ago(minutes: 5),
                            "session": session(SessionKey(80 + n), epic.0, minutes: 5, epic.1),
                        ]
                    return .object(chat.merging(own) { $1 })
                }),
            "sessions": .array(
                epics.indices.map { n in
                    session(SessionKey(60 + n), "A Task of it", minutes: 9, Self.live(.idle, ["stage": "ready"]))
                }),
        ]
        return data
    }()

    /// An Epic whose Tasks shipped in piles between its other ones: one of three with an unread session, a flagged one that
    /// stays whole, one over a parent Task's chat, and one at the end, whose last card nothing covers.
    static let shippedTasks: FixtureData = {
        var data = nothing
        let epic: JSON = ["id": "github:me/app#1070", "reference": "#1070", "title": "Local-first work"]
        let parentTask: JSON = ["id": "github:me/app#1207", "reference": "#1207", "title": "Trackers offline"]
        let flag: JSON = [
            "key": "needs_review", "note": "Try it on the iPad",
            "kind": ["name": "Needs Review", "color": "purple", "priority": "normal"], "at": 1,
        ]
        let tasks: [(key: SessionKey, worker: String, title: String, stage: WorkStage, fields: [String: JSON])] = [
            (60, "1094-local-first-architecture", "Architecture for local-first work", .shipped, [:]),
            (61, "1103-steady-kit-tests", "Tests hold up on a busy machine", .shipped, ["unread": true]),
            (62, "1196-launch-reports", "Take a report only from its launch", .shipped, [:]),
            (63, "1201-state-database", "Move sessions to the database", .implementing, [:]),
            (64, "1202-scopes", "Scopes between projects", .shipped, [:]),
            (65, "1203-accounts", "Accounts on a host", .shipped, ["flag": flag]),
            (66, "1204-runners", "Runners beside the daemon", .shipped, [:]),
            (67, "1208-queue", "Queue what the tracker missed", .shipped, [:]),
            (68, "1209-replay", "Replay it once back online", .ready, [:]),
            (69, "1205-hooks", "Hooks for a worker's start", .shipped, [:]),
            (70, "1206-cleanup", "Remove the old state files", .shipped, [:]),
        ]
        func chat(_ id: Int64, _ item: JSON, _ kind: JSON, _ title: String) -> JSON {
            [
                "chat": .integer(id), "name": .string(title), "parent": kind, "favorite": false,
                "subject": ["kind": "parent", "project": ProjectRef.at(project).json, "item": item],
                "gates": ["plan": false, "submit": false, "ship": true],
                "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
                "message_at": ago(minutes: 2),
                "session": session(
                    SessionKey(80 + id), title, minutes: 2, live(.working, ["stage": "implementing"])),
            ]
        }
        func child(_ key: Int64) -> JSON { ["kind": "session", "session": .integer(key)] }
        func parent(_ item: JSON, _ kind: JSON) -> JSON {
            guard case .object(let fields) = item else { return item }
            return .object(fields.merging(["kind": kind]) { $1 })
        }
        let nested: JSON = [
            "parent": parent(parentTask, "task"), "chat": 11, "created_at": ago(minutes: 90),
            "children": [child(67), child(68)],
        ]
        data.sessions = [
            "type": "sessions",
            "groups": [
                [
                    "parent": parent(epic, "epic"), "chat": 10, "created_at": ago(minutes: 100),
                    "children": .array(
                        (60...66).map(child) + [["kind": "group", "group": nested]] + (69...70).map(child)),
                ]
            ],
            "chats": [chat(10, epic, "epic", "Local-first work"), chat(11, parentTask, "task", "Trackers offline")],
            "sessions": .array(
                tasks.map { task in
                    let place: [String: JSON] = [
                        "stage": .string(task.stage.rawValue),
                        "checkout": ["kind": "worker", "name": .string(task.worker)],
                    ]
                    return session(
                        task.key, task.title, minutes: 9,
                        live(task.stage == .implementing ? .working : .idle, clients: 0, place)
                            .merging(task.fields) { $1 })
                }),
        ]
        return data
    }()

    /// Two projects that had one path: the earlier one's flagged and running threads, and the chat and thread of the one
    /// that's there now.
    static let sharedPath: FixtureData = {
        var data = nothing
        let of = { (id: Int64, fields: [String: JSON]) -> [String: JSON] in
            let place: [String: JSON] = [
                "kind": "thread", "workspace": .string(project), "checkout": ["kind": "source"],
                "project": ["id": .integer(id), "name": "app", "path": .string(project)],
            ]
            return fields.merging(place) { $1 }
        }
        let flag: JSON = [
            "key": "on_hold", "note": "after the review",
            "kind": ["name": "On Hold", "color": "gray", "priority": "low"], "at": 1,
        ]
        data.sessions = [
            "type": "sessions", "groups": [],
            "chats": [
                [
                    "chat": 2, "name": "app's agent", "favorite": false, "message_at": ago(minutes: 5),
                    "subject": [
                        "kind": "project", "project": ["id": 2, "name": "app", "path": .string(project)],
                    ],
                    "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
                ]
            ],
            "sessions": [
                session(60, "Talk through the release", minutes: 90, of(1, ["state": "stopped", "flag": flag])),
                session(61, "Where the cache is kept", minutes: 60, of(1, live(.working))),
                session(62, "First look around", minutes: 4, of(2, live(.idle))),
            ],
        ]
        return data
    }()

    /// Many projects, for what narrows the list: `app` with an Epic over sessions, a flagged and a blocked one, and a draft;
    /// eleven others with one or two sessions. The Assistant is unread and waits for the user.
    static let projects: FixtureData = {
        var data = nothing
        let epic: JSON = ["id": "github:me/app#200", "reference": "#200", "title": "Notifications"]
        let item = { (reference: String, title: String) -> [String: JSON] in
            [
                "item": [
                    "id": .string("github:me/app\(reference)"), "reference": .string(reference),
                    "title": .string(title),
                ]
            ]
        }
        func at(_ name: String, _ worker: String, _ fields: [String: JSON]) -> [String: JSON] {
            let source = "/Users/me/Projects/\(name)"
            return fields.merging([
                "project": ProjectRef.at(source).json, "workspace": .string("\(source).workers/\(worker)"),
                "checkout": ["kind": "worker", "name": .string(worker)],
            ]) { $1 }
        }
        let models: JSON = ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]]
        let quiet = [
            "api-gateway", "billing", "blog", "design-tokens", "dotfiles", "homebrew-tap", "infra", "kiddo", "recipes",
            "relay", "site",
        ]
        let own: [JSON] = [
            session(
                41, "Filter the sidebar", minutes: 2,
                at(
                    "app", "958-filter-the-sidebar",
                    live(.needsInput, ["stage": "planning", "unread": true]).merging(item("#958", "Filter")) { $1 })),
            session(
                42, "Relay install and token", minutes: 18,
                at("app", "889-relay-token", live(.needsInput, ["stage": "implementing"]))),
            session(
                43, "Notifications are opt-in", minutes: 9_000,
                at("app", "885-opt-in", ["state": "stopped", "stage": "shipped"])),
            session(
                44, "Merge queue keeps its order", minutes: 34,
                at("app", "1069-merge-queue", live(.idle, ["stage": "ready", "unread": true]))),
            session(
                45, "Login window flashes on wake", minutes: 1,
                at("app", "1071-login-window", live(.working, ["stage": "implementing"]))),
            session(
                46, "Queue of what waits for you", minutes: 4_000,
                at(
                    "app", "867-queue",
                    [
                        "state": "stopped", "stage": "blocked",
                        "flag": [
                            "key": "on_hold", "note": "after the filter ships",
                            "kind": ["name": "On Hold", "color": "gray", "priority": "low"],
                        ],
                    ])),
        ]
        data.drafts = [
            [
                "key": "later", "text": [["text": "Try the sidebar with 200 sessions"]],
                "updated_at": ago(minutes: 300), "project": ProjectRef.at(project).json,
                "target": [
                    "kind": "new_session", "project": DraftProject.at(project).json,
                    "checkout": ["kind": "new_worker"],
                    "runtime": "sandbox", "gates": ["plan": false, "submit": true, "ship": true],
                ],
            ]
        ]
        let others = quiet.enumerated().map { n, name in
            let states: [[String: JSON]] = [
                live(.idle, ["stage": "ready"]), ["state": "stopped", "stage": "shipped"],
                live(.working, ["stage": "implementing"]), live(.idle),
            ]
            return session(
                SessionKey(50 + n),
                ["Upgrade dependencies", "Fix flaky tests", "Trim the build", "Add a changelog"][n % 4],
                minutes: Int64(60 + n * 700), at(name, "\(n + 3)-worker", states[n % 4]))
        }
        data.sessions = [
            "type": "sessions", "sessions": .array(own + others),
            "groups": [
                [
                    "parent": [
                        "id": "github:me/app#200", "reference": "#200", "title": "Notifications", "kind": "epic",
                    ],
                    "chat": 10, "created_at": ago(minutes: 559),
                    "children": [["kind": "session", "session": 42], ["kind": "session", "session": 43]],
                ]
            ],
            "chats": [
                [
                    "chat": 1, "subject": ["kind": "app"], "name": "Assistant", "favorite": false, "models": models,
                    "message_at": ago(minutes: 7),
                    "session": inNoProject(
                        session(39, "Assistant", minutes: 7, live(.needsInput, ["unread": true]))),
                ],
                [
                    "chat": 2, "subject": ["kind": "project", "project": ProjectRef.at(project).json],
                    "name": "app's agent",
                    "favorite": true, "message_at": ago(minutes: 90), "models": models,
                ],
                [
                    "chat": 10, "subject": ["kind": "parent", "project": ProjectRef.at(project).json, "item": epic],
                    "name": "Notifications", "parent": "epic", "favorite": false, "message_at": ago(minutes: 240),
                    "gates": ["plan": false, "submit": false, "ship": true], "models": models,
                    "session": session(38, "Notifications", minutes: 240, live(.idle, ["stage": "implementing"])),
                ],
            ],
        ]
        return data
    }()

    /// The Assistant's first session, starting or not started: its folder is no project's.
    static func assistant(failed: Bool) -> FixtureData {
        var data = nothing
        let folder = "/Users/me/.local/share/piton/chat"
        var fields: [String: JSON] = [
            "run": "first", "step": "launch", "workspace": .string(folder), "checkout": ["kind": "source"],
            "state": failed ? "failed" : "creating",
            "draft": true,
        ]
        data.drafts = [boxDraft("first-39", in: 39, "What can you do?")]
        if failed {
            fields["message"] = "the launch step didn't finish within 60s"
            fields["error"] = ["kind": "timed_out", "step": "launch", "after_secs": 60]
        }
        data.sessions = [
            "type": "sessions", "sessions": [], "groups": [],
            "chats": [
                [
                    "chat": 1, "subject": ["kind": "app"], "name": "Assistant", "favorite": false,
                    "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
                    "session": inNoProject(session(39, "Assistant", minutes: 0, fields)),
                ]
            ],
        ]
        return data
    }

    private static func inNoProject(_ session: JSON) -> JSON {
        guard case .object(var fields) = session else { preconditionFailure("a session is an object") }
        fields["project"] = nil
        return .object(fields)
    }

    /// `projects`' first session that needs input, once it's answered: it works.
    static let answered: SessionEntry = {
        let entry = session(
            41, "Filter the sidebar", minutes: 0, live(.working, ["stage": "planning"]))
        do { return try entry.decode(SessionEntry.self) } catch { preconditionFailure("answered: \(error)") }
    }()

    /// The fixture's settings where Settings shows them: it has most under one section with one title, as its tests only
    /// read their values. Integrations has none of its own there, so mise's switch is made from Tailscale's.
    private static func settings(_ fixture: [JSON]) -> [JSON] {
        let places: [String: (SettingsSection, subsection: String, title: String)] = [
            "logging.default_level": (.logging, "Host", "Default Level"),
            "logging.file": (.logging, "Host", "File"),
            "approvals.timeout": (.sessions, "Approvals", "Timeout"),
            "pi.stop.kill_after": (.pi, "Stop", "Kill After"),
            "chats.assistant.context_budget": (.chats, "Assistant", "Context Budget"),
            "workers.clone.skipped_paths": (.workers, "Worker Clone", "Skipped Paths"),
            "sandbox.presets": (.sandbox, "Profile", "Presets"),
            "sandbox.filesystem": (.sandbox, "Filesystem", "Paths"),
            "integrations.mise.enabled": (.integrations, "mise", "mise"),
            #"appearance.tokens."font.body.family""#: (.appearance, "Fonts", "Text"),
            #"appearance.tokens."font.mono.family""#: (.appearance, "Fonts", "Code"),
            "appearance.dark_palette": (.appearance, "Theme", "Dark Palette"),
        ]
        let mise = fixture.first { $0["key"] == "integrations.tailscale.enabled" }.map { tailscale -> JSON in
            guard case .object(var setting) = tailscale else { return tailscale }
            setting["key"] = "integrations.mise.enabled"
            setting["warning"] = nil
            setting["description"] = "Run sessions through mise"
            return .object(setting)
        }
        // Rows of text, one changed by the user; the fixture's daemon has no such setting.
        let labels = [("working", "Working", "Working"), ("ready", "Ready", "Your turn")].compactMap {
            key, title, value -> JSON? in
            guard case .object(var setting)? = mise else { return nil }
            setting["key"] = .string("sessions.status_labels.\(key)")
            setting["value"] = .string(value)
            setting["default"] = .string(title)
            setting["value_type"] = ["kind": "text"]
            setting["description"] = .string("What a session shows in place of \(title)")
            setting["title"] = .string(title)
            setting["place"] = ["section": "sessions", "subsection": "Status Labels", "advanced": false]
            setting["applies"] = ["kind": "live"]
            return .object(setting)
        }
        return (fixture + labels + [mise].compactMap(\.self)).map { setting in
            guard case .object(var placed) = setting, let key = setting["key"]?.string, let place = places[key] else {
                return setting
            }
            placed["place"] = [
                "section": .string(place.0.rawValue), "subsection": .string(place.subsection), "advanced": false,
            ]
            placed["title"] = .string(place.title)
            return .object(placed)
        }
    }

    /// The idle session's context: every widget with something in it.
    private static var context: JSON {
        guard case .object(var line)? = file("context.json")[0] else {
            preconditionFailure("context.json has no context")
        }
        line["session"] = .integer(Int64(Session.idle))
        return .object(line)
    }

    // MARK: The session list

    private static func session(_ key: SessionKey, _ title: String, minutes: Int64, _ fields: [String: JSON]) -> JSON {
        .object(
            [
                "key": .integer(Int64(key)), "kind": "session", "project": ProjectRef.at(project).json,
                "workspace": .string("\(project).workers/\(key)"),
                "checkout": ["kind": "worker", "name": .string("\(key)")], "runtime": "sandbox",
                "reviewers": [["kind": "follow"]], "gates": ["plan": false, "submit": true, "ship": true],
                "started_by": ["kind": "user"], "title": .string(title), "created_at": ago(minutes: 600 - Int64(key)),
                "updated_at": ago(minutes: minutes), "message_at": ago(minutes: minutes),
            ].merging(fields) { $1 })
    }

    private static func live(_ status: SessionStatus, clients: Int64 = 1, _ fields: [String: JSON] = [:]) -> [String:
        JSON]
    {
        [
            "state": "live", "status": .string(status.rawValue), "active_at": ago(minutes: 3),
            "clients": .integer(clients),
        ]
        .merging(fields) { $1 }
    }

    private static let sessions: JSON = [
        "type": "sessions",
        "sessions": [
            session(
                Session.idle, "Keep the reading spot", minutes: 4,
                live(
                    .idle, clients: 2,
                    ["item": ["id": "github:me/app#624", "reference": "#624", "title": "Reading spot"]])),
            session(Session.working, "Paint titles by state", minutes: 1, live(.working)),
            session(Session.asking, "Run the host suites", minutes: 12, live(.needsInput, ["unread": true])),
            session(
                Session.empty, "New thread", minutes: 30,
                live(.idle, ["workspace": .string(project), "checkout": ["kind": "source"], "runtime": "host"])),
            session(Session.stopped, "Move the settings into sections", minutes: 2_000, ["state": "stopped"]),
            session(
                Session.failed, "Fix login", minutes: 50,
                [
                    "state": "failed", "run": "first", "step": "launch",
                    "message": "the launch step didn't finish within 60s",
                    "error": ["kind": "timed_out", "step": "launch", "after_secs": 60],
                    "draft": true,
                ]),
            session(
                Session.creating, "Draw the diff in two columns", minutes: 0,
                ["state": "creating", "run": "first", "step": "launch", "draft": true]),
        ],
        "groups": [],
        "chats": [
            [
                "chat": 1, "subject": ["kind": "app"], "name": "Assistant", "favorite": false,
                "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
            ],
            [
                "chat": 2, "subject": ["kind": "project", "project": ProjectRef.at(project).json],
                "name": "app's agent",
                "favorite": true, "message_at": ago(minutes: 90),
                "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
            ],
        ],
    ]

    private static func agent(
        _ address: JSON, _ kind: String, _ name: String, _ state: String, _ fields: [String: JSON] = [:]
    ) -> JSON {
        .object(
            ["address": address, "kind": .string(kind), "name": .string(name), "state": .string(state)]
                .merging(fields) { $1 })
    }

    private static func snapshot(
        _ session: SessionKey, _ title: String, _ status: SessionStatus, _ items: [JSON], state: [String: JSON] = [:]
    ) -> JSON {
        let line = LongConversation.snapshot(
            session: session, seq: 0, items: items, hasMore: false, title: title, status: status)
        guard case .object(var fields) = line, case .object(let shown)? = fields["state"] else { return line }
        fields["state"] = .object(shown.merging(state) { $1 })
        return .object(fields)
    }

    /// A conversation no pi runs, read from its file: no state, and nothing after it.
    private static func read(_ session: SessionKey, _ items: [JSON]) -> JSON {
        guard case .object(var fields) = snapshot(session, "", .idle, items) else { return .null }
        fields["state"] = .null
        return .object(fields)
    }

    // MARK: Search

    /// `app()`, whose search finds `results` with `words`.
    static func searching(_ results: [JSON], words: [String]) -> FixtureData {
        var data = app()
        data.replies["sessions.search"] = found(results, words: words)
        return data
    }

    private static func found(_ results: [JSON], words: [String]) -> JSON {
        ["results": .array(results), "words": .array(words.map(JSON.string)), "more": false, "reading": false]
    }

    /// Messages of `Conversation.finished` in a stopped, a running, and a deleted worker's session, newest first.
    static let results: [JSON] = [
        result(Session.stopped, "session", "Move the settings into sections", item: 6),
        result(Session.stopped, "session", "Move the settings into sections", item: 1),
        result(Session.working, "session", "Paint titles by state", item: 6),
        result(Session.past, "archived", "Name the row's colors", item: 1),
    ]

    /// One the conversation doesn't have any more.
    static let lostResult = result(Session.stopped, "session", "Move the settings into sections", item: 90)

    private static func result(_ session: SessionKey, _ place: String, _ title: String, item: Int) -> JSON {
        [
            "session": .integer(Int64(session)), "place": ["kind": .string(place)], "title": .string(title),
            "project": ProjectRef.at(project).json, "role": item == 1 ? "user" : "agent",
            "at": .integer(LongConversation.time + Int64(item)),
            "text": item == 1
                ? "Make the row's title follow the session's state, and test it."
                : "The title follows the state now, and the tests pass. What changed: Row.color switches over every state, so a new one doesn't compile until it has a color."
                ,
        ]
    }

    // MARK: Answers

    private static func command(_ name: String, _ kind: String, _ description: String) -> JSON {
        ["name": .string(name), "kind": .string(kind), "description": .string(description)]
    }

    private static let replies: [String: JSON] = [
        "commands.list": [
            "commands": [
                command("context", "command", "Show context usage, tools, skills, and session billing"),
                command(
                    "mcp", "command", "Manage MCP servers: sign in, reconnect, enable or disable, and change exposure"),
                command("rules", "command", "Show discovered rules and current activation state"),
                ["name": "changelog", "kind": "prompt"],
                command("review", "prompt", "Review the working tree against a checklist"),
                command(
                    "commit", "skill",
                    "Create a focused Git commit when explicitly requested or authorized by the active workflow.\nRespect the repository's commit style."
                ),
                command("skill:review", "skill", "Review a change and report its problems, worst first"),
                command("task", "skill", "Use for one piece of work: plans it, implements it, and has it reviewed"),
                command("todo", "skill", "Report a defect or friction as a tracker item"),
                command("project-setup", "skill", "Set up workflows for a repository"),
            ]
        ],
        "sessions.search": found(results, words: ["title", "state"]),
        "models.list": [
            "providers": ["anthropic", "openai"],
            "models": [
                [
                    "provider": "anthropic", "id": "claude-opus", "name": "Claude Opus",
                    "thinking": ["off", "low", "medium", "high"], "default_thinking": "high",
                ],
                [
                    "provider": "anthropic", "id": "claude-sonnet", "name": "Claude Sonnet",
                    "thinking": ["off", "low", "medium", "high"], "default_thinking": "medium",
                ],
                ["provider": "openai", "id": "gpt-mini", "name": "GPT Mini", "thinking": ["off"]],
            ],
            "default": ["model": ["provider": "anthropic", "id": "claude-opus"], "thinking": "high"],
        ],
        "projects.list": [
            "favorites": [["path": .string(project), "name": "app", "state": "available"]],
            "recent": [
                ["path": "/Users/me/Projects/site", "name": "site", "state": "available"],
                [
                    "path": "/Users/me/old", "name": "old", "state": "unavailable",
                    "reason": "/Users/me/old isn't in a configured project folder",
                ],
            ],
        ],
        "workspaces.tree": [
            "roots": [
                [
                    "kind": "group", "name": "Projects", "path": "/Users/me/Projects",
                    "children": [
                        ["kind": "workspace", "name": "app", "path": .string(project)],
                        ["kind": "workspace", "name": "site", "path": "/Users/me/Projects/site"],
                    ],
                ]
            ],
            "truncated": false,
        ],
        "project.open": file("project-open.json")[0] ?? .null,
        "project.workers": file("project-workers.json"),
        "project.sessions": file("project-sessions.json"),
        "files.list": [
            "kind": "files", "root": .string(project),
            "files": [
                "README.md", "Sources/App/Main.swift", "Sources/App/Session/Row.swift",
                "Sources/App/Session/List.swift",
                "Tests/RowTests.swift",
            ],
            "truncated": false,
        ],
        "agents.list": [
            "agents": [
                agent(["kind": "chat", "chat": 2], "project_chat", "app's agent", "stopped"),
                agent(
                    ["kind": "session", "session": .integer(Int64(Session.working))], "session",
                    "Paint titles by state",
                    "working", ["worker": "22"]),
                agent(
                    ["kind": "session", "session": .integer(Int64(Session.asking))], "session",
                    "#631 Run the host suites",
                    "working",
                    [
                        "item": ["id": "github:me/app#631", "reference": "#631", "title": "Run the host suites"],
                        "worker": "23",
                    ]),
                agent(
                    ["kind": "session", "session": .integer(Int64(Session.stopped))], "session",
                    "Move the settings into sections, one for each part of the app that has any", "stopped",
                    ["worker": "25"]),
            ]
        ],
        "agent.find": ["found": .null],
        "session.file": [
            "content": ["kind": "text", "shown": ["language": "swift", "text": .string(Code.new)], "more": 0]
        ],
        "session.changes": [
            "root": .string(project),
            "unstaged": [["path": "Sources/App/Session/Row.swift", "status": "modified"]],
            "staged": [["path": "Tests/RowTests.swift", "status": "added"]], "truncated": false,
        ],
        "session.change_diff": ["content": ["kind": "text", "shown": Code.diff, "more": 0]],
        "session.tool_diff": [
            "path": "Sources/App/Session/Row.swift", "language": "swift", "diff": Code.fileDiff,
        ],
        "session.file_review": [
            "files": [
                [
                    "path": "/w/.piton/config.toml", "language": "toml",
                    "diff": Code.fileDiff,
                ]
            ]
        ],
        "chat.memory": [
            "entries": [], "size": 0, "budget": 4_000, "write_mode": "auto",
        ],
    ]

    /// A file before and after a change.
    private enum Code {
        /// `diff` as a file's own.
        static let fileDiff: JSON = {
            guard case .object(var file) = diff else { return .null }
            file["kind"] = "files"
            return .object(file)
        }()

        static let new = """
            struct Row {
                let title: String
                let state: State

                var color: Color {
                    switch state {
                    case .working: .blue
                    case .idle: .gray
                    }
                }
            }

            """

        /// `color` following the state, instead of one gray: `old` has only the removed lines, as the daemon sends it.
        static let diff: JSON = [
            "blocks": [
                ["kind": "same", "old": 1, "new": 1, "lines": 4],
                ["kind": "changed", "old": 5, "removed": 1, "new": 5, "added": 6],
                ["kind": "same", "old": 6, "new": 11, "lines": 1],
            ],
            "old": [
                "code": [
                    "language": "swift",
                    "text": "    var color: Color { .gray }\n",
                ]
            ],
            "new": ["code": ["language": "swift", "text": .string(new)]],
        ]
    }

    /// The mockups `mockups()` has: three variants of a settings page.
    enum Mockups {
        static let names = ["Cards", "List", "Compact"]

        /// Which variant the agent is to build.
        static let pick: JSON = [
            "id": "pick-1", "class": "input", "title": "Which layout should I build?", "asker": ["kind": "agent"],
            "waiting": 0, "subject": ["kind": "preview", "preview": 1, "revision": 2, "title": "Settings page"],
            "fields": [
                [
                    "id": "variant", "label": "", "kind": "choice", "own": true,
                    "options": .array(
                        names.map { ["id": .string($0), "label": .string($0), "recommended": false] }),
                ]
            ],
            "answers": [["answer": "send", "label": "Send"], ["answer": "dismiss", "label": "Skip"]],
        ]

        private static func comment(
            _ number: Int64, on revision: Int64, _ text: String, _ target: JSON, _ state: JSON, variant: Int64 = 0
        ) -> JSON {
            [
                "number": .integer(number), "revision": .integer(revision), "variant": .integer(variant),
                "size": ["name": "panel", "width": 640, "height": 700], "target": target, "text": .string(text),
                "at": ago(minutes: 2), "state": state,
            ]
        }

        private static func element(_ tag: String, _ role: String, _ name: String, _ selector: String) -> JSON {
            [
                "kind": "element", "on": "page", "tag": .string(tag), "role": .string(role), "name": .string(name),
                "selector": .string(selector), "bounds": ["x": 0, "y": 0, "width": 10, "height": 10],
            ]
        }

        private static let edit = element("button", "button", "Edit", "main > section:nth-of-type(1) > button")
        private static let search = element(
            "input", "textbox", "Search themes", "main > section:nth-of-type(2) > input")
        private static let heading = element("header", "banner", "Settings", "header")

        /// Two drafts on the newest revision.
        static let drafts: JSON = [
            comment(1, on: 2, "Make this the filled button, it's what people come for.", edit, ["kind": "draft"]),
            comment(
                2, on: 2, "Does this need to be here? The sidebar has a search already.", search, ["kind": "draft"]),
        ]

        /// The same, answered with the third revision.
        static let draftsAnswered: JSON = [
            comment(
                1, on: 2, "Make this the filled button, it's what people come for.", edit, answer(3, "It's filled now.")
            ),
            comment(
                2, on: 2, "Does this need to be here? The sidebar has a search already.", search,
                answer(3, "Removed it.")),
        ]

        /// Sent on the first revision, answered with the second, and a new draft.
        static let answered: JSON = [
            comment(
                1, on: 1, "Too much room around the title.", heading,
                [
                    "kind": "answered", "at": ago(minutes: 30), "revision": 2,
                    "text": "Halved the padding, on every size.",
                ]),
            comment(
                2, on: 1, "Which themes does it find?", search, ["kind": "sent", "at": ago(minutes: 30)], variant: 1),
            comment(3, on: 2, "Make this the filled button.", edit, ["kind": "draft"]),
        ]

        private static func answer(_ revision: Int64, _ text: String) -> JSON {
            ["kind": "answered", "at": ago(minutes: 20), "revision": .integer(revision), "text": .string(text)]
        }

        /// Over four revisions: comments in every group, seen from the newest or from an older one.
        static let grouped: JSON = [
            comment(
                1, on: 1, "Too much room around the title.", heading, answer(2, "Halved the padding, on every size.")),
            comment(
                2, on: 1, "Which themes does it find?", search, answer(2, "Yours and the built-in ones."), variant: 1),
            comment(3, on: 2, "Say what it edits.", edit, answer(3, "It's \u{201c}Edit account\u{201d} now.")),
            comment(4, on: 2, "Could this search by color too?", search, ["kind": "sent", "at": ago(minutes: 30)]),
            comment(
                5, on: 3, "Keep the title in view while the page scrolls.", heading, answer(4, "It stays on top."),
                variant: 1),
            comment(
                6, on: 3, "Does this need to be here? The sidebar has a search already.", search, ["kind": "draft"]),
            comment(7, on: 4, "Make this the filled button, it's what people come for.", edit, ["kind": "draft"]),
            comment(8, on: 4, "More room between the rows.", heading, ["kind": "draft"], variant: 1),
            comment(9, on: 4, "Why is this first?", heading, ["kind": "sent", "at": ago(minutes: 1)]),
        ]

        static func previews(_ comments: JSON, revisions: Int64) -> JSON {
            let variants = { (names: ArraySlice<String>) -> JSON in
                .array(names.map { ["name": .string($0), "content": ["kind": "page"]] })
            }
            return [
                [
                    "id": 2, "title": "Empty state", "seen": 1,
                    "revisions": [["number": 1, "at": ago(minutes: 90), "variants": variants(names[..<1])]],
                    "comments": [],
                ],
                [
                    "id": 1, "title": "Settings page", "seen": 1,
                    "revisions": .array(
                        (1...revisions).map { number in
                            [
                                "number": .integer(number), "at": ago(minutes: 3 + 10 * (revisions - number)),
                                "variants": variants(number == 1 ? names[..<2] : names[...]),
                            ]
                        }),
                    "comments": comments,
                ],
            ]
        }

        /// It says how wide it's laid out, and has two columns only on a wide screen.
        static let pages: [String] = names.map { name in
            """
            <!doctype html><meta name="viewport" content="width=device-width"><title>\(name)</title><style>
            :root { color-scheme: light dark }
            body { margin: 0; font: 15px -apple-system; background: light-dark(#f6f5f2, #1b1c20) }
            header { padding: 20px 24px; background: light-dark(#fff, #26272d); font-weight: 600; font-size: 20px }
            main { display: grid; gap: 16px; padding: 24px }
            @media (min-width: 700px) { main { grid-template-columns: 1fr 1fr } }
            section { padding: 18px; background: light-dark(#fff, #26272d); border-radius: \(name == "Cards" ? 14 : 0)px }
            small { opacity: .6 } button { font: inherit; padding: 6px 12px }
            </style><header>Settings \u{b7} \(name) <small id="width"></small></header><main>
            <section><b>Account</b><p>Name, email, and devices.</p><button>Edit</button></section>
            <section><b>Appearance</b><p>Theme, fonts, and density.</p><input placeholder="Search themes"></section>
            <section><b>Notifications</b><p>What reaches your phone.</p></section>
            <section><b>Shortcuts</b><p>Every action has a key.</p></section></main>
            <script>const say = () => { document.getElementById("width").textContent = innerWidth + " px" };
            say(); addEventListener("resize", say)</script>
            """
        }
    }

    // MARK: Conversations

    enum Conversation {
        /// `finished`, then a mockup the agent tried in its browser and showed.
        static let mockup: [JSON] = {
            let tried = [
                inWords("page-1", "open_page", about: #""Cards" at file:///mockups/cards.html (390×844)"#),
                inWords(
                    "page-2", "type_on_screen", about: #""gate" into textbox "Search themes""#,
                    outcome: "screen changed"),
                inWords("page-3", "press_on_screen", about: #"button "Edit""#, outcome: "nothing changed"),
            ]
            let show = tool("mockup-1", "show_mockup", ["title": "Settings page"], "The user can open it.")
            guard case .object(var item) = show.item(id: 9, message: 8, status: .finished) else { return finished }
            item["view"] = [
                "type": "preview", "preview": 1, "revision": 2, "title": "Settings page",
                "variants": .array(Mockups.names.map(JSON.string)),
            ]
            item["actions"] = [["type": "showed", "title": "Settings page"]]
            return finished + [
                LongConversation.user(id: 7, text: "Show me how the settings page could look."),
                LongConversation.assistant(id: 8, text: "", calls: tried.map(\.call) + [show], streaming: false),
            ] + tried.enumerated().map { $1.item(80 + $0) } + [
                .object(item),
                LongConversation.assistant(
                    id: 10, text: "Three ways to lay it out. **Cards** reads best on a phone.", calls: [],
                    streaming: false),
            ]
        }()

        /// A turn that ran a few tools and answered.
        static let finished: [JSON] = {
            let read = tool(
                "read-1", "read", ["path": "Sources/App/Session/Row.swift"], "struct Row {\n    let title: String\n}")
            let test = tool(
                "bash-1", "bash", ["command": "swift test --filter RowTests"],
                "Test run with 4 tests passed after 0.2 seconds.")
            let broken = tool(
                "bash-2", "bash", ["command": "swift build"], "error: missing return in 'color'", failed: true)
            return [
                LongConversation.user(id: 1, text: "Make the row's title follow the session's **state**, and test it."),
                LongConversation.assistant(
                    id: 2, text: "I'll read the row first, then build and test it.", calls: [read, broken, test],
                    streaming: false),
                read.item(id: 3, message: 2, status: .finished), broken.item(id: 4, message: 2, status: .finished),
                test.item(id: 5, message: 2, status: .finished),
                LongConversation.assistant(id: 6, text: Fixtures.answer, calls: [], streaming: false),
            ]
        }()

        /// `finished`, then a message of each kind from other agents.
        static let agentMessages: [JSON] = {
            let sender: JSON = ["name": "Paint titles by state", "session": .integer(Int64(Session.working))]
            let messages: [JSON] = [
                ["id": 1, "kind": "message", "from": sender, "text": "The titles are painted."],
                ["id": 2, "kind": "question", "from": sender, "text": "Should a stopped session's title be dimmed?"],
                ["id": 3, "kind": "reply", "to": 1, "from": sender, "text": "Yes, the row's height stays the same."],
                ["id": 4, "kind": "notice", "from": sender, "text": "Done."],
            ]
            return finished + [
                [
                    "type": "agent_message", "id": 7, "timestamp": .integer(LongConversation.time + 7),
                    "messages": .array(messages),
                ]
            ]
        }()

        /// A long paste of prose.
        static let notes: String = (1...14).map { step in
            "\(step). Open the list, scroll a few screens up, and switch to another session and back: the place it was left "
                + "at is the one it shows, to the point."
        }.joined(separator: "\n")

        /// Long messages of the user's: a paste, then a log between two lines of text.
        static let long: [JSON] = {
            let log = (1...60).map { "[\($0)/60] Compiling Row\($0).swift" }.joined(separator: "\n")
            return [
                LongConversation.user(id: 1, text: "Check these by hand:\n\n" + notes),
                LongConversation.assistant(id: 2, text: "All of them hold.", calls: [], streaming: false),
                LongConversation.user(
                    id: 3, text: "The build says this:\n\n```sh\n\(log)\n```\n\nWhy is it building **every** row again?"
                ),
                LongConversation.assistant(
                    id: 4, text: "The state's file changed, and each row imports it.", calls: [], streaming: false),
            ]
        }()

        /// References, as the daemon finds them in a message's text.
        static let row = WrittenReference(
            written: "[file: Sources/App/Session/Row.swift]", reference: .file(path: "Sources/App/Session/Row.swift"))
        static let tests = WrittenReference(
            written: "[file: Tests/RowTests.swift]", reference: .file(path: "Tests/RowTests.swift"))
        static let spot = WrittenReference(
            written: "[agent: #624 Reading spot, session:21]",
            reference: .agent(.session(Session.idle), name: "#624 Reading spot"))
        /// One with a name longer than a chip shows, which was deleted since.
        static let settings = WrittenReference(
            written: "[agent: Move the settings into sections, one for each part of the app that has any, session:99]",
            reference: .agent(
                .session(99), name: "Move the settings into sections, one for each part of the app that has any"))

        /// A message of the user's with files in it, in a sentence, starting a line, side by side, in bold, and in code, and
        /// with sessions.
        static let references: [JSON] = {
            let text = """
                Make the title in \(row.written) follow the session's state, and cover it in \(tests.written), which has the other colors.
                \(row.written)\(tests.written) are **all of \(row.written)** that changes. Read \(spot.written) and \(settings.written) first.

                - `cat \(tests.written)`
                """
            guard case .object(var user) = LongConversation.user(id: 1, text: text) else { return [] }
            user["content"] = [
                [
                    "type": "text", "text": .string(text),
                    "references": [row.json, tests.json, spot.json, settings.json],
                ]
            ]
            return [
                .object(user),
                LongConversation.assistant(id: 2, text: "I'll read both first.", calls: [], streaming: false),
            ]
        }()

        /// Long pastes, as the daemon writes them.
        static let pastedCode = pasted(
            """
            struct RowTitle: View {
                let session: SessionEntry
                @Environment(\\.theme) private var theme

                var body: some View {
                    Text(session.title)
                        .foregroundStyle(color)
                        .lineLimit(1)
                }

                /// The state's color; a finished session has the text's own.
                private var color: Color {
                    switch session.state {
                    case .working: theme.accent
                    case .failed: theme.danger.fg
                    case .done: theme.text
                    }
                }
            }
            """, "swift", ["kind": "code", "language": "swift"])
        static let pastedLog = pasted(
            """
            The build on the other Mac stops here, after a clean checkout and with the same tools. It worked yesterday, before the \
            theme's change went in.

            """
                + (1...14).map { "12:04:\($0 + 10) step \($0) of 14 finished, nothing to report" }.joined(
                    separator: "\n"),
            "text", ["kind": "text"])

        private static func pasted(_ text: String, _ info: String, _ content: JSON) -> WrittenReference {
            let reference: JSON = ["kind": "paste", "text": .string(text), "content": content]
            guard let paste = try? reference.decode(Reference.self) else { preconditionFailure("no paste") }
            return WrittenReference(written: "```\(info) pasted\n\(text)\n```", reference: paste)
        }

        static let pastes: [JSON] = {
            let text = "Why is the title gray?\n\(pastedCode.written)\nThe log says **nothing**:\n\(pastedLog.written)"
            guard case .object(var user) = LongConversation.user(id: 1, text: text) else { return [] }
            // An app never says what a paste is taken for, so its own JSON lacks it.
            let code: JSON = [
                "written": .string(pastedCode.written),
                "reference": [
                    "kind": "paste", "text": .string(pastedCode.reference.target),
                    "content": ["kind": "code", "language": "swift"],
                ],
            ]
            user["content"] = [["type": "text", "text": .string(text), "references": [code, pastedLog.json]]]
            return [
                .object(user),
                LongConversation.assistant(id: 2, text: "I'll look at the state first.", calls: [], streaming: false),
            ]
        }()

        /// The same, with a new turn running a command.
        static let running: [JSON] = {
            let test = tool("bash-3", "bash", ["command": "mise run test"], "")
            return finished + [
                LongConversation.user(id: 7, text: "Now run every test."),
                LongConversation.assistant(id: 8, text: "Running them all.", calls: [test], streaming: true),
                test.item(
                    id: 9, message: 8,
                    status: .running(preview: "Building for debugging...\n[12/40] Compiling Row.swift")),
            ]
        }()

        /// A call its tool put in words, as the core shows it: what it was about, and what came of it.
        private static func inWords(
            _ id: String, _ name: String, about: String, outcome: String? = nil
        ) -> (call: LongConversation.ToolCall, item: @Sendable (Int) -> JSON) {
            let call = tool(id, name, [:], "")
            return (
                call,
                { number in
                    let item = call.item(id: number, message: 8, status: .finished)
                    guard case .object(var fields) = item else { return item }
                    fields["kind"] = ["type": "other", "input": .string(about)]
                    fields["summary"] = outcome.map(JSON.string) ?? .null
                    return .object(fields)
                }
            )
        }

        private static func tool(
            _ id: String, _ name: String, _ args: JSON, _ output: String, failed: Bool = false
        ) -> LongConversation.ToolCall {
            LongConversation.ToolCall(id: id, name: name, args: args, output: output, failed: failed, truncated: false)
        }
    }

    /// An agent's answer with every kind of Markdown a message has.
    static let answer = """
        The title follows the state now, and the tests pass. What changed:

        - `Row.color` switches over **every** state, so a new one doesn't compile until it has a color.
        - The [list](https://example.com/list) reads it instead of its own copy.

        ```swift
        var color: Color {
            switch state {
            case .working: .blue
            case .idle: .gray
            }
        }
        ```

        | State | Color |
        | --- | --- |
        | working | blue |
        | idle | gray |

        ## Left to do

        1. Check the light theme.
        2. Rename `State` to `SessionState`.

        > The old gray was too light on the raised surface.
        """

    /// An agent's answer with a diagram.
    static let diagram = """
        A session moves between its states:

        ```mermaid
        graph LR
            Idle -->|prompt| Working
            Working -->|answer| Idle
        ```
        """

    // MARK: Questions

    enum Questions {
        /// Running a command outside the sandbox, with a rule to save, and some time left to answer.
        static let command: JSON = {
            guard case .object(var question)? = file("snapshot.json")["state"]?["question"] else {
                preconditionFailure("snapshot.json has no question")
            }
            question["deadline"] = ago(minutes: -9)
            return .object(question)
        }()
        private static func numbered(_ index: Int) -> JSON { file("questions.json")[index] ?? .null }
        static let choice = numbered(0)
        static let yesNo = numbered(1)
        /// A page to open, and a text to paste back.
        static let text = numbered(2)
        /// A file's change to approve.
        static let changes = numbered(3)
        /// Every kind of field.
        static let form = numbered(4)
        /// Another server for the project's token, which only the user can allow.
        static let agreement = numbered(6)
        static let connection = numbered(7)
    }
}
