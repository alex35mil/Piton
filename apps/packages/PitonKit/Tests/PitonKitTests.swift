import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

// The fixtures are written by the daemon's tests (`fixtures` in cli/src/session/view.rs). A protocol change the Swift types
// don't follow fails here.

private func fixture(_ name: String) throws -> Data {
    let url = try #require(Bundle.module.url(forResource: name, withExtension: nil, subdirectory: "Fixtures"))
    return try Data(contentsOf: url)
}

private func lines(_ name: String) throws -> [Data] {
    try String(decoding: fixture(name), as: UTF8.self)
        .split(separator: "\n")
        .map { Data($0.utf8) }
}

private let decoder = JSONDecoder()

@Test func protocolVersionMatchesDaemon() {
    #expect(protocolVersion == 1)
}

@Test func decodesSnapshots() throws {
    let empty = try decoder.decode(Incoming.self, from: fixture("snapshot-empty.json"))
    guard case .snapshot(let e) = empty else {
        Issue.record("not a snapshot")
        return
    }
    #expect(e.items.isEmpty)
    #expect(e.state == nil)

    let line = try decoder.decode(Incoming.self, from: fixture("snapshot.json"))
    guard case .snapshot(let snapshot) = line else {
        Issue.record("not a snapshot")
        return
    }
    #expect(snapshot.session == 7)
    // The tool turn, a steer pi delivered, a retry's notice, and the run's line.
    #expect(snapshot.items.count == 6)
    guard case .user(let steered) = snapshot.items[3], case .run(let line) = snapshot.items[5] else {
        Issue.record("no steer and run line")
        return
    }
    #expect(steered.delivery == .steer)
    #expect(line.outcome == .aborted)
    #expect(line.text == "Aborted")
    let state = try #require(snapshot.state)
    #expect(state.status == .needsInput)
    #expect(state.runtime == .sandbox)
    #expect(state.title == "run it")
    // pi's model with the levels it supports (`minimal` turned off by its map), and the session's level.
    #expect(state.model?.ref == ModelRef(provider: "anthropic", id: "claude-sonnet-4"))
    #expect(state.model?.name == "Claude Sonnet 4")
    #expect(state.model?.thinking == [.off, .low, .medium, .high])
    #expect(state.thinkingLevel == .high)
    let question = try #require(state.question)
    #expect(question.questionClass == .approval)
    #expect(question.asker == Question.Asker(kind: .agent, reason: "it starts a sandbox of its own"))
    #expect(question.subject == .command("sh cli/tests/probe/protected.sh"))
    #expect(question.deadline == Date(timeIntervalSince1970: 1_700_000_600))
    #expect(question.waiting == 1)
    // pi compacts as the run goes on.
    #expect(state.compaction == ActiveCompaction(reason: .threshold))
}

/// A compaction's summary carries its tokens: before and after for one the core saw end, before only for an older one; a
/// branch summary has none. Encoding gives back what was decoded.
@Test func decodesCompactionSummaries() throws {
    let snapshot = try decodeSnapshot("snapshot-compacted.json")
    let summaries = snapshot.items.compactMap { item -> SummaryItem? in
        if case .summary(let summary) = item { summary } else { nil }
    }
    #expect(
        summaries.map(\.kind) == [
            .compaction(CompactionTokens(before: 90000, after: nil)),
            .compaction(CompactionTokens(before: 150_000, after: 32000)),
            .branch,
        ])
    #expect(summaries[1].text == "We fixed the login.")
    #expect(snapshot.state?.compaction == nil)
    for summary in summaries {
        let again = try decoder.decode(SummaryItem.self, from: JSONEncoder().encode(summary))
        #expect(again == summary)
    }
}

@Test func changesRebuildTheSnapshot() throws {
    var model = SessionModel(session: 7)
    try model.apply(try decodeSnapshot("snapshot-empty.json"))
    var sawReset = false
    var verbs: [String?] = []
    for data in try lines("changes.jsonl") {
        guard case .change(let change) = try decoder.decode(Incoming.self, from: data) else {
            Issue.record("not a change")
            return
        }
        if case .state(let state) = change.change { verbs.append(state.run?.verb) }
        if case .reset = change.change {
            sawReset = true
            #expect(model.items.count == 6, "before the reset, changes alone rebuilt every item")
            let snapshot = try decodeSnapshot("snapshot.json")
            #expect(model.items == snapshot.items, "changes applied in order equal the snapshot")
            #expect(model.state == snapshot.state)
        }
        try model.apply(change)
    }
    #expect(sawReset)
    #expect(verbs.first == "Cooking spaghetti", "the state names the run's verb while it works")
    #expect(model.resumePoint == nil, "after a reset it waits for a snapshot")
    #expect(model.items.isEmpty)
}

/// A copy that has the turn up to its first delta, caught up in one step, equals the snapshot after the turn.
@Test func aCatchUpBringsACopyCurrent() throws {
    var model = SessionModel(session: 7)
    let empty = try decodeSnapshot("snapshot-empty.json")
    try model.apply(empty)
    #expect(model.resumePoint == ResumePoint(view: 1_700_000_000_000_000, seq: 0))
    for data in try lines("changes.jsonl") {
        guard case .change(let change) = try decoder.decode(Incoming.self, from: data) else { return }
        try model.apply(change)
        if case .delta = change.change { break }
    }
    let kept = model
    guard case .catchUp(let catchUp) = try decoder.decode(Incoming.self, from: fixture("catch-up.json")) else {
        Issue.record("not a catch-up")
        return
    }
    try model.apply(catchUp)
    let after = try decodeSnapshot("snapshot-turn.json")
    #expect(model.items == after.items)
    #expect(model.state == after.state)
    #expect(model.seq == after.seq)
    #expect(model.resumePoint == ResumePoint(view: after.view, seq: after.seq))

    // Another view's catch-up, or one behind the copy, is refused: the connection resyncs.
    var other = kept
    let foreign = CatchUp(session: 7, view: 1, seq: catchUp.seq, items: [], state: nil)
    #expect(throws: SessionModel.ApplyError.wrongCatchUp(view: 1, seq: catchUp.seq)) { try other.apply(foreign) }
    var current = model
    let behind = CatchUp(session: 7, view: after.view, seq: 1, items: [], state: nil)
    #expect(throws: SessionModel.ApplyError.wrongCatchUp(view: after.view, seq: 1)) { try current.apply(behind) }
}

/// A catch-up replaces the items the copy has, appends the newer ones, and skips older ones it never loaded.
@Test func aCatchUpSkipsItemsOlderThanTheCopysWindow() throws {
    var model = SessionModel(session: 7)
    let snapshot = try decodeSnapshot("snapshot-turn.json")
    let items = snapshot.items
    // The copy has only the last two items (a window), as one opened on a long conversation has.
    let window = Snapshot(
        session: 7, view: snapshot.view, seq: snapshot.seq, items: Array(items.suffix(2)), hasMore: true,
        firstID: 1, state: snapshot.state)
    try model.apply(window)
    let catchUp = CatchUp(
        session: 7, view: snapshot.view, seq: snapshot.seq + 3, items: [items[0], items[items.count - 1]],
        state: snapshot.state)
    try model.apply(catchUp)
    #expect(model.items == Array(items.suffix(2)), "the older item isn't added out of order")
    #expect(model.seq == snapshot.seq + 3)
}

@Test func streamingDeltasAccumulate() throws {
    var model = SessionModel(session: 7)
    try model.apply(try decodeSnapshot("snapshot-empty.json"))
    for data in try lines("changes.jsonl").prefix(5) {
        guard case .change(let change) = try decoder.decode(Incoming.self, from: data) else { return }
        try model.apply(change)
    }
    guard case .assistant(let message) = model.items.last else {
        Issue.record("no assistant item")
        return
    }
    #expect(message.streaming)
    #expect(message.content.first?["text"]?.string == "Running")
}

@Test func imageNotesAreStripped() {
    let note =
        "[Image: original 3604x2440, displayed at 2000x1354. Multiply coordinates by 1.80 to map to original image.]"
    #expect(ImageNotes.strip("look at this\n\n\(note)\n\(note)") == "look at this")
    #expect(ImageNotes.strip("[Image converted from image/heic to image/png.]\n\(note)") == "")
    #expect(ImageNotes.strip("Read image file [image/png]\n\(note)") == "Read image file [image/png]")
    #expect(ImageNotes.strip("see [Image: original 1x1] here") == "see [Image: original 1x1] here")
    #expect(ImageNotes.strip("  untouched  ") == "  untouched  ")
}

@Test func imagesFitTheirNaturalSizeOrTheBounds() {
    let bounds = CGSize(width: 1000, height: 800)
    // A Retina screenshot on a Retina screen: half its pixels, not shrunk further.
    #expect(
        ImageFit.size(pixels: CGSize(width: 1200, height: 800), scale: 2, within: bounds)
            == CGSize(width: 600, height: 400))
    // Larger than the bounds: fitted, proportions kept.
    #expect(
        ImageFit.size(pixels: CGSize(width: 4000, height: 2000), scale: 2, within: bounds)
            == CGSize(width: 1000, height: 500))
    #expect(
        ImageFit.size(pixels: CGSize(width: 1000, height: 3200), scale: 2, within: bounds)
            == CGSize(width: 250, height: 800))
    #expect(ImageFit.size(pixels: .zero, scale: 2, within: bounds) == .zero)
}

@Test func imageWindowsSitJustAboveCenterButNoHigherThanAFullOne() {
    func anchor(_ height: CGFloat) -> CGFloat { ImageFit.verticalAnchor(height: height, available: 1000) }
    // The largest window (80%): its top at 10%, exactly centered.
    #expect(abs(anchor(800) - 0.5) < 0.0001)
    // A small one: 40% of the free space above it, so a little above center.
    #expect(abs(anchor(200) - 0.4) < 0.0001)
    // A large one would sit above 10% at 40% (top at 88): its top is held at 10%.
    #expect(abs(anchor(780) - 100.0 / 220) < 0.0001)
    // No room to move: centered.
    #expect(ImageFit.verticalAnchor(height: 1000, available: 1000) == 0.5)
}

/// A message's text joins its text blocks, leaving thinking out.
@Test func textJoinsTheTextBlocks() throws {
    let json =
        #"{"id":1,"content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"x"},"#
        + #"{"type":"text","text":"x"}],"streaming":false}"#
    #expect(try decoder.decode(AssistantItem.self, from: Data(json.utf8)).text == "x\n\nx")
}

@Test func toolsLinkToTheirMessage() throws {
    let snapshot = try decodeSnapshot("snapshot.json")
    var model = SessionModel(session: 7)
    try model.apply(snapshot)
    guard case .assistant(let message) = model.items[1] else {
        Issue.record("item 1 isn't the assistant message")
        return
    }
    let tools = model.tools(of: message.id)
    #expect(tools.count == 1)
    #expect(tools.first?.name == "bash")
    #expect(tools.first?.status == .done)
    #expect(tools.first?.preview == "a\nb")
    #expect(tools.first?.kind == .bash(command: "ls"))
}

@Test func gapsAreDetected() throws {
    var model = SessionModel(session: 7)
    try model.apply(try decodeSnapshot("snapshot-empty.json"))
    let all = try lines("changes.jsonl")
    guard case .change(let second) = try decoder.decode(Incoming.self, from: all[1]) else { return }
    #expect(throws: SessionModel.ApplyError.gap(expected: 1, got: 2)) { try model.apply(second) }
}

@Test func conversationHistoryPrepends() throws {
    let page = try decoder.decode(ConversationHistory.self, from: fixture("conversation-history.json"))
    #expect(page.items.count == 2)
    #expect(!page.hasMore)
    var model = SessionModel(session: 7)
    let snapshot = try decodeSnapshot("snapshot.json")
    try model.apply(snapshot)
    model.prepend(page)
    #expect(model.items.count == snapshot.items.count, "known items aren't duplicated")
}

/// A chat's history across a rotation, as the daemon pages it: the earlier session's message, a divider per rotation
/// (with its reason, or none when it wasn't kept), and the next session's carry-over, each its own entry, in id order.
/// An empty chat session's snapshot pages back from its first id.
/// The chats around what the window shows start one level up from it: for a session, the chat of the nearest group
/// holding it, then its project's, then the app's; for a chat, the same above it, never itself.
@Test func theChatsAroundStartNearestWhatsOnScreen() {
    let item = SessionItem(id: "github:o/r#10", reference: "#10", title: "Epic")
    let app = ChatEntry(chat: 1, subject: .app, name: "Assistant")
    let project = ChatEntry(chat: 2, subject: .project(.at("/p/app")), name: "app's Agent")
    let epic = ChatEntry(chat: 3, subject: .parent(.at("/p/app"), item: item), name: "Epic", parentKind: .epic)
    let task = ChatEntry(
        chat: 4, subject: .parent(.at("/p/app"), item: SessionItem(id: "github:o/r#20", reference: "#20", title: "T")),
        name: "T", parentKind: .task)
    let other = ChatEntry(chat: 5, subject: .project(.at("/p/site")), name: "site's Agent")
    let chats = [app, project, epic, task, other]
    // Epic #10 holds session 7 and parent Task #20, which holds session 8.
    let nested = SessionGroup(
        parent: .init(id: "github:o/r#20", reference: "#20", title: "T", kind: .task), chat: 4, createdAt: 0,
        children: [.session(8)])
    let groups = [
        SessionGroup(
            parent: .init(id: item.id, reference: "#10", title: "Epic", kind: .epic), chat: 3, createdAt: 0,
            children: [.session(7), .group(nested)])
    ]
    let around = { (focus: Store.ChatFocus) in
        Store.chatsAround(focus, chats: chats, groups: groups, project: { _ in .at("/p/app") }).map(\.chat)
    }
    #expect(around(.session(8)) == [4, 2, 1], "the nearest parent's chat, the project's, the app's")
    #expect(around(.session(7)) == [3, 2, 1])
    #expect(around(.session(9)) == [2, 1], "a session in no group: its project's")
    #expect(around(.chat(4)) == [3, 2, 1], "a parent Task's chat: its Epic's, the project's")
    #expect(around(.chat(3)) == [2, 1], "an Epic's chat: its project's")
    #expect(around(.chat(5)) == [1], "a project's chat: the app's, never itself")
    #expect(around(.chat(1)).isEmpty, "the Assistant: nothing above it")
    #expect(around(.project(.at("/p/app"))) == [2, 1])
    #expect(around(.nothing) == [1])

    // Project's Chat: the project of what's on screen, an Epic's chat's included; none over a project's or the app's.
    let source = { (focus: Store.ChatFocus) in
        Store.projectOfChat(for: focus, chats: chats, project: { _ in .at("/p/app") })
    }
    #expect(source(.session(7)) == .at("/p/app"))
    #expect(source(.chat(3)) == .at("/p/app"), "an Epic's chat runs in its project")
    #expect(source(.chat(2)) == nil && source(.chat(1)) == nil)
    #expect(source(.project(.at("/p/site"))) == .at("/p/site"))
    #expect(source(.nothing) == nil)
    // Workstream Chat: the nearest Epic or parent Task holding it.
    let parent = { (focus: Store.ChatFocus) in Store.parentChat(for: focus, groups: groups) }
    #expect(parent(.session(8)) == 4)
    #expect(parent(.session(7)) == 3)
    #expect(parent(.chat(4)) == 3, "a parent Task's chat: its Epic's")
    #expect(parent(.chat(3)) == nil && parent(.session(9)) == nil && parent(.project(.at("/p/app"))) == nil)
}

/// A chat's memory as the daemon sends it: entries with their sources, the size against the budget, the write mode, and
/// the warning; a change is sent as the daemon reads it.
@Test func memoryDecodesAndChangesEncode() throws {
    let memory = try JSON.object([
        "entries": .array([
            .object([
                "id": .integer(1), "text": .string("Keep replies short"), "at": .integer(5),
                "source": .object(["kind": .string("user")]),
            ]),
            .object([
                "id": .integer(2), "text": .string("Backlog, no Priority"), "at": .integer(6),
                "source": .object(["kind": .string("session"), "file": .string("a.jsonl"), "turn": .integer(3)]),
            ]),
        ]),
        "size": .integer(1640), "budget": .integer(1500), "write_mode": .string("save-explicit"),
        "warning": .string("memory is at 1640 of its 1500 tokens"),
    ]).decode(MemoryView.self)
    #expect(memory.entries.map(\.source) == [.user, .session(file: "a.jsonl", turn: 3)])
    #expect(memory.writeMode == .saveExplicit)
    #expect(memory.warning != nil)
    #expect(
        Request.chatMemoryChange(7, .replace(id: 2, text: "x")).json(id: "c")["change"]
            == .object(["kind": .string("replace"), "id": .integer(2), "text": .string("x")]))
    #expect(Request.chatMemorySource(7, entry: 2).json(id: "c")["type"] == .string("chat.memory_source"))
}

@Test func aChatsHistoryDecodesItsDividersAndCarryOver() throws {
    let page = try decoder.decode(ConversationHistory.self, from: fixture("chat-history.json"))
    #expect(page.items.map(\.id) == page.items.map(\.id).sorted())
    guard case .rotation(let cleared) = page.items[1], case .rotation(let unknown) = page.items[2],
        case .carryOver(let carried) = page.items[3]
    else {
        Issue.record("expected two dividers and a carry-over: \(page.items)")
        return
    }
    #expect(cleared.reason == .clear)
    #expect(unknown.reason == nil)
    #expect(carried.exchanges == [CarriedExchange(user: "remember solarized", assistant: "Saved.")])
    #expect(carried.ended == 1_793_340_000_500)
    let session: SessionKey = 1
    var model = SessionModel(session: session)
    try model.apply(
        Snapshot(
            session: session, view: 1, seq: 0, items: [], hasMore: true, firstID: carried.id + 1, state: nil))
    #expect(model.earliest == carried.id + 1, "an empty view pages back from its first id")
    model.prepend(page)
    #expect(model.earliest == page.items[0].id)
    #expect(
        model.entries.map { entry -> String in
            switch entry {
            case .user: "u"
            case .rotation: "d"
            case .carryOver: "c"
            case .agentMessage: "m"
            case .assistant, .tools, .summary, .notice, .run, .other: "?"
            }
        } == ["u", "d", "d", "c", "m"], "each its own entry")
}

/// Other agents' messages decode with their sender, its link, and what each is (an answer names its question).
@Test func agentMessagesDecodeWithTheirSender() throws {
    let page = try decoder.decode(ConversationHistory.self, from: fixture("chat-history.json"))
    guard case .agentMessage(let batch) = page.items[4] else {
        Issue.record("expected agent messages: \(page.items)")
        return
    }
    #expect(batch.messages.map(\.kind) == [.question, .reply(to: 40), .notice])
    #expect(batch.messages[0].from == AgentMessageSender(name: "#12 Fix login", session: 87, chat: nil))
    #expect(batch.messages[1].from.chat == 2, "a chat's answer links to the chat")
    #expect(batch.messages[2].from.session == 87, "a notice is from the child it's about")
    #expect(batch.messages[0].sentAt == 1_793_350_000_000)
    #expect(batch.messages[2].sentAt == nil, "a batch kept from before the time was written")
    #expect(batch.timestamp == 1_793_360_000_100)
    let again = try decoder.decode(Item.self, from: JSONEncoder().encode(Item.agentMessage(batch)))
    #expect(again == .agentMessage(batch), "it round-trips")
}

@Test func decodesSetupReport() throws {
    let report = try decoder.decode(SetupReport.self, from: fixture("setup.json"))
    #expect(report.format == SetupReport.format)
    #expect(report.steps.map(\.step) == [.prerequisites, .cli, .daemon, .remoteAccess, .state])
    #expect(report.steps[0].status == .ok(detail: "pi: /opt/bin/pi"))
    guard case .missing(let problems, .apply) = report.steps[1].status else {
        Issue.record("cli isn't missing with an apply fix")
        return
    }
    #expect(problems.count == 1)
    #expect(
        report.steps[2].status
            == .missing(problems: ["the daemon isn't running"], fix: .app(summary: "Start Piton at login")))
    #expect(
        report.steps[3].status
            == .missing(problems: ["tailscale isn't running"], fix: .manual(instructions: ["Start Tailscale"])))
    #expect(report.steps[4].status == .failed(message: "disk full"))
    #expect(!report.left.isEmpty)
}

/// The look before the host has ever sent a theme is the daemon's built-in theme, token for token.
/// The bundled built-in theme (written by the daemon's tests) loads: both palettes and the tokens every view reads.
@Test func builtInThemeLoads() throws {
    let theme = ResolvedTheme.builtIn
    #expect(theme.theme == "piton")
    #expect(theme.dark.id == "graphite" && theme.light.id == "light")
    #expect(theme.tokens["shape.corner"] == .name("round"))
    // Half the overlay's 5 pt corner: the rows' inset leaves no room for a concentric one.
    #expect(theme.tokens["row.radius"] == .number(2.5))
    #expect(theme.dark.colors["row.selected.background"] == "#FFFFFF14")
}

@Test func decodesDaemonState() throws {
    guard case .daemon(let state) = try decoder.decode(Incoming.self, from: fixture("daemon.json")) else {
        Issue.record("not a daemon line")
        return
    }
    #expect(state.version == "0.1.0 (abc1234)")
    #expect(state.hostID == "0123456789abcdef0123456789abcdef")
    #expect(state.settingsError == nil)
    #expect(state.backupProblem?.hasPrefix("Today's backup") == true)
    #expect(state.setting(.host, "daemon.keep_awake")?.placement == .local)
    let roots = try #require(state.setting(.host, "projects.folders"))
    #expect(roots.location == .file(placement: .shared))
    #expect(roots.sorted == [0] && state.setting(.host, "daemon.keep_awake")?.sorted == nil)
    #expect(roots.valueType == .textList && roots.value == .array([.string("~/Projects")]))
    #expect(
        state.setting(.host, "logging.default_level")?.valueType
            == .choice(options: [SettingChoice("info"), SettingChoice("debug", description: "Every request")]))
    #expect(state.setting(.host, "logging.default_level")?.placement == nil)
    #expect(state.setting(.host, "approvals.timeout")?.valueType == .duration(never: true))
    #expect(state.setting(.host, "approvals.timeout")?.value == .string("never"))
    #expect(state.setting(.host, "pi.stop.kill_after")?.valueType == .duration(never: false))
    let budget = try #require(state.setting(.project, "chats.assistant.context_budget"))
    #expect(
        budget.valueType
            == .integerOrWord(
                amount: SettingAmount(min: 10_000, max: 1_000_000, step: 10_000, unit: "tokens", whole: true),
                start: 100_000, numberTitle: "Tokens", word: SettingChoice("window", title: "Model's Window")))
    #expect(budget.value == .string("window"))
    #expect(try decoder.decode(SettingValueType.self, from: JSONEncoder().encode(budget.valueType)) == budget.valueType)
    let models = try #require(state.setting(.project, "sessions.defaults.models"))
    let work = ModelChoice(model: .pattern("p/a"), thinking: .high)
    #expect(models.valueType == .models && SettingModels(models.value) == .profile(name: "work", choice: work))
    let profiles = try #require(state.setting(.project, "models.profiles"))
    #expect(profiles.valueType == .modelProfiles && SettingEntries(profiles)?.rows.map(\.models) == [work])
    // The kinds of flags, a default one as the user changed it; a shortcut names one by its key.
    #expect(state.sessionFlags.map(\.label) == ["Needs Decision", "Needs Review", "Monitoring", "Hold"])
    // Every status's word, with the user's own.
    #expect(state.statusLabels.word(WorkStage.ready) == "Your turn")
    #expect(state.statusLabels.word(SessionStatus.needsInput) == StatusLabels.builtIn.needsInput)
    let flags = try #require(state.setting(.host, "sessions.flags"))
    let entries = try #require(FlagEntries(flags))
    #expect(entries.colors == FlagColor.allCases.map { SettingChoice($0.rawValue) }, "every color")
    #expect(entries.priorities == FlagPriority.allCases.map { SettingChoice($0.rawValue) })
    #expect(entries.rows.map(\.name) == ["Needs Decision", "Needs Review", "Monitoring", "On Hold"])
    #expect(entries.rows.map(\.placement) == [nil, nil, nil, .shared])
    #expect(try decoder.decode(SettingValueType.self, from: JSONEncoder().encode(flags.valueType)) == flags.valueType)
    #expect(Keymap(file: state.keyboardShortcuts, device: .ipad).boundFlags == ["on_hold"])
    let port = try #require(state.setting(.host, "integrations.tailscale.port"))
    #expect(port.applies == .restart(pending: true))
    #expect(roots.applies == .live)
    // Settings > Workspace as the daemon lists it: pairs of text, and the widgets with what each shows.
    let verbs = try #require(state.setting(.host, "workspace.runs.verbs.custom"))
    #expect(verbs.valueType == .textPairs(first: "Brewing coffee", second: "Brewed coffee"))
    #expect(!verbs.place.advanced && verbs.placement == .shared)
    #expect(verbs.valueType.text(verbs.value) == "Brewing coffee, Brewed coffee\nHerding cats, Herded cats")
    guard case .sessionWidgets(let widgets)? = state.setting(.client, SessionWidgetPreferences.key)?.valueType else {
        Issue.record("the widgets' own type")
        return
    }
    #expect(widgets.map(\.name) == SessionWidget.allCases.map(\.rawValue), "every widget the app draws")
    #expect(widgets.filter { !$0.extends }.map(\.name) == ["apps", "limits"])
    // Unset, a client setting is its default with no section. The apps' own defaults, for before a host answers, are
    // the same.
    let width = try #require(state.setting(.client, LayoutPreferences.columnMaxWidthKey))
    #expect(width.location == .devices(sections: [:], section: nil))
    #expect(LayoutPreferences.columnMaxWidth(in: state) == LayoutPreferences.defaultColumnMaxWidth)
    #expect(LayoutPreferences.sessionCards(in: state) == LayoutPreferences.defaultSessionCards)
    #expect(LayoutPreferences.diffLayout(in: state) == LayoutPreferences.defaultDiffLayout)
    guard case .choice(let layouts)? = state.setting(.client, LayoutPreferences.diffLayoutKey)?.valueType else {
        Issue.record("a choice of layouts")
        return
    }
    #expect(layouts.map(\.name) == DiffLayoutPreference.allCases.map(\.rawValue), "every one the app knows")
    // Client settings are per device section: every section the file sets, and the one in effect here.
    #expect(
        state.setting(.client, ThemeFont.text.key)?.location
            == .devices(sections: [.default: .string("Inter"), .ipad: .string("Berkeley Mono")], section: .default))
    #expect(state.setting(.client, ThemeFont.code.key)?.location == .devices(sections: [:], section: nil))
    #expect(state.setting(.client, ThemeFont.code.key)?.value == .null)
    // The theme the host resolved for this device: Midnight for dark, and every theme for the selects.
    let theme = try #require(state.theme.resolved)
    #expect(theme.theme == "piton" && theme.mode == .system)
    #expect(theme.dark.id == "midnight" && theme.dark.appearance == .dark)
    #expect(theme.dark.colors["color.surface.base"] == "#0B0C0E")
    #expect(theme.tokens["font.body.size"] == .number(16))
    #expect(theme.tokens["font.mono.family"] == .families(["system-mono"]))
    // Piton's own override, resolved.
    #expect(theme.tokens["control.icon.weight"] == .name("bold"))
    #expect(theme.tokens["shape.corner"] == .name("round"))
    #expect(state.theme.error == nil)
    #expect(state.theme.contrast == ["Night: labels and hints reads at 3.1:1 (needs 4.5:1)"])
    #expect(state.theme.themes.map(\.id) == ["neon", "piton"])
    // The tokens the user can set, and the overrides in effect (Piton with Midnight; Neon's waits, unlisted).
    let accent = try #require(state.theme.tokens.first { $0.key == "color.accent.fg" })
    #expect(accent.title == "Accent" && accent.tokenType == .color && accent.groupTitle == "Role Colors")
    #expect(!accent.advanced)
    #expect(state.theme.tokens.first { $0.key == "control.icon.weight" }?.advanced == true)
    #expect(state.theme.tokens.first { $0.key == "control.icon.weight" }?.tokenType.inPalette == false)
    #expect(!state.theme.tokens.contains { $0.key == "font.body.family" || $0.key == "corner.m" })
    #expect(
        state.theme.customizations.map(\.target) == [
            .everyTheme, .theme("piton"), .palette(theme: "piton", palette: "midnight"),
        ])
    let spacing = try #require(state.theme.customizations.first)
    #expect(spacing.setting.key == CustomizationTarget.everyTheme.key("space.m"))
    #expect(spacing.setting.valueType == .token(.length(SettingAmount(min: 0, max: nil, step: 1, unit: "pt"))))
    #expect(spacing.setting.title == "Medium Spacing")
    #expect(
        state.theme.tokens.first { $0.key == "control.pressed.opacity" }?.tokenType
            == .number(SettingAmount(min: 0, max: 1, step: 0.05)))
    #expect(spacing.setting.place.subsection == "Spacing and Layout")
    #expect(
        spacing.setting.location == .devices(sections: [.default: .integer(12), .mac: .integer(14)], section: .mac))
    let midnight = state.theme.customizations[2]
    #expect(midnight.setting.value == .string("#7AE7FF"))
    #expect(
        midnight.setting.key
            == CustomizationTarget.palette(theme: "piton", palette: "midnight").key("color.accent.fg"))
    #expect(
        state.theme.customizations[1].setting.valueType
            == .token(.fontWeight(names: ["regular", "medium", "semibold", "bold"])))
    #expect(ThemeColor(hex: "#FFFFFF21")?.alpha == 33.0 / 255)
    #expect(state.setting(.project, "workers.clone.skipped_paths")?.value == .array([.string(".build")]))
    // Per-entry settings list each file's entries: a key in both files is two, the shared one overridden.
    let filesystem = try #require(state.setting(.project, "sandbox.filesystem").flatMap(SettingEntries.init))
    #expect(filesystem.rows.map(\.placement) == [.local, .shared])
    #expect(filesystem.rows.map(\.isOverridden) == [false, true])
    let presets = try #require(state.setting(.project, "sandbox.presets").flatMap(SettingEntries.init))
    #expect(presets.rows[1].overridden == .options(["login"]))
    #expect(presets.rows[0].choice?.options.first?.values.map(\.name) == ["token", "keychain"])
    #expect(presets.available.map(\.name) == ["mise", "rust", "node", "swift"])
    // An integration enabled but not installed carries its warning; other settings have none.
    #expect(state.setting(.host, "integrations.tailscale.enabled")?.warning?.contains("tailscale") == true)
    #expect(state.setting(.host, "daemon.keep_awake")?.warning == nil)
    // Where Settings shows each setting, and its sections in order: the daemon's, and the bundled copy the same.
    let tailscale = try #require(state.setting(.host, "integrations.tailscale.enabled"))
    #expect(tailscale.place == SettingPlace(section: .connection, subsection: "Tailscale", advanced: false))
    #expect(tailscale.title == "Tailscale" && tailscale.description != nil)
    #expect(port.place.advanced && port.description == nil)
    #expect(state.settingsSections.map(\.section) == SettingsSection.allCases)
    #expect(state.settingsSections.first?.group == .app && state.settingsSections.last?.group == .system)
    // The fixture's state is the Mac's; the bundled lists are each device's: the iPhone has no Keyboard section.
    #expect(state.settingsSections == SettingsSectionInfo.bundled(for: .mac))
    #expect(SettingsSectionInfo.bundled(for: .ipad) == state.settingsSections)
    #expect(
        SettingsSectionInfo.bundled(for: .iphone).map(\.section)
            == SettingsSection.allCases.filter { $0 != .keyboard })
    // Each subsection's caption says where its settings live; whole numbers carry their range.
    let connection = try #require(state.settingsSections.first { $0.section == .connection })
    #expect(connection.caption("Tailscale") == "config.host.toml › [integrations.tailscale]")
    #expect(port.valueType == .integer(min: 1, max: 65535, step: 1, unit: nil))
    #expect(SettingScope.host.fileName(.local) == "config.host.local.toml")
    #expect(state.keepAwake && state.pushNotifications && state.badge == 3 && state.awake && state.sessions == 2)
    #expect(
        state.logging
            == HostLogging(policy: .debug(expiration: .until(unixMS: 1234)), default: .info))
    #expect(
        state.credentialRefresh
            == .waiting(
                secrets: .named(["GITHUB_TOKEN"]),
                sessions: [CredentialSession(session: 2, title: "Fix login", status: .working)]))
}

/// What a restart answers, as the daemon's tests write it.
@Test func decodesRestartReplies() throws {
    let json = try decoder.decode(JSON.self, from: fixture("restart.json"))
    #expect(try #require(json["restarted"]).decode(RestartReply.self) == .restarted)
    #expect(
        try #require(json["unfinished"]).decode(RestartReply.self)
            == .unfinished(Unfinished(working: true, needsInput: false, queued: 2)))
}

/// The credential refresh's wire shapes, as the daemon's tests write them.
@Test func decodesCredentialRefresh() throws {
    let json = try decoder.decode(JSON.self, from: fixture("credentials.json"))
    let listing = try #require(json["list"]).decode(CredentialListing.self)
    guard case .ready(let secrets, let sessions) = listing else {
        Issue.record("not ready: \(listing)")
        return
    }
    #expect(secrets == [CredentialInUse(secret: "GITHUB_TOKEN", sessions: [1, 2])])
    #expect(sessions.map(\.status) == [.idle, .needsInput])
    #expect(try #require(json["own"]).decode(CredentialListing.self) == .ready(secrets: [], sessions: []))
    #expect(try #require(json["off"]).decode(CredentialListing.self) == .fnoxOff)
    #expect(
        try #require(json["busy"]).decode(CredentialReply.self)
            == .busy([CredentialSession(session: 2, title: nil, status: .working)]))
    #expect(
        try #require(json["done"]).decode(CredentialReply.self)
            == .done(CredentialOutcome(restarted: [1], failed: [.init(session: 2, message: "launch: pi exited")])))
    #expect(
        try #require(json["ended"]).decode(CredentialRefresh.self)
            == .ended(CredentialOutcome(restarted: [1, 2], failed: [])))
    #expect(try #require(json["restarting"]).decode(CredentialRefresh.self) == .restarting)
    #expect(try #require(json["canceled"]).decode(CredentialRefresh.self) == .canceled)
    #expect(try #require(json["none"]).decode(CredentialRefresh.self) == .none)
}

@Test func groupsSessionsByProjectNewestFirstAcrossCheckouts() throws {
    /// A session in `project`, its checkout `checkout` (`nil`: the source checkout, else a worker's name), in `state`.
    /// Its kind is the checkout's, as the daemon decides it; `thread: false` keeps one at the source a session, as
    /// these older cases were written.
    func session(
        _ key: SessionKey, _ project: String, _ worker: String?, _ state: [String: JSON], thread: Bool = false
    ) throws
        -> SessionEntry
    {
        var fields: [String: JSON] = [
            "key": .integer(Int64(key)), "kind": .string(thread ? "thread" : "session"),
            "project": ProjectRef.at(project).json,
            "runtime": .string("sandbox"),
            "reviewers": .array([.object(["kind": .string("follow")])]),
            "gates": .object(["plan": .bool(false), "submit": .bool(true), "ship": .bool(true)]),
            "created_at": .integer(Int64(key)), "updated_at": .integer(Int64(key)),
            "checkout": worker.map { .object(["kind": .string("worker"), "name": .string($0)]) }
                ?? .object(["kind": .string("source")]),
        ]
        fields.merge(state) { _, new in new }
        return try JSON.object(fields).decode(SessionEntry.self)
    }
    let live = { (status: String) -> [String: JSON] in
        ["state": .string("live"), "status": .string(status), "active_at": .integer(0), "clients": .integer(0)]
    }
    let groups = Store.group(
        [
            try session(1, "/p/app", nil, live("idle")),
            try session(2, "/p/app", "fix", live("idle")),
            try session(3, "/p/app", "add", ["state": .string("stopped")]),
            // A project named like a workers folder is still a project, not a worker of `site`: the daemon decides.
            try session(4, "/p/site.workers", nil, live("needs_input")),
            try session(5, "/p/app", nil, live("working")),
            try session(6, "/p/app", nil, ["state": .string("stopped")]),
        ],
        drafts: [
            try JSON.object([
                "key": .string("d1"), "text": MessageText("later").json, "updated_at": .integer(9),
                "project": ProjectRef.at("/p/new").json,
                "target": .object([
                    "kind": .string("new_session"), "project": DraftProject.at("/p/new").json,
                    "checkout": .object(["kind": .string("new_worker")]), "runtime": .string("sandbox"),
                    "gates": Gates.defaults.json,
                ]),
            ]).decode(Draft.self)
        ])
    #expect(
        groups.map(\.name) == ["app", "new", "site.workers"],
        "by name, whatever their states; a project with only a draft is listed too")
    let app = groups[0]
    #expect(app.sessions.map(\.key) == [6, 5, 3, 2, 1], "newest first, whatever their states or checkouts")
    #expect(app.sessionCount == 5)
    #expect(app.rows.map(\.id) == app.sessions.map { "session:\($0.key)" }, "no groups: one row each")
    #expect(app.waiting == ProjectGroup.Waiting())
    #expect(groups[2].waiting == ProjectGroup.Waiting(needsInput: 1, failed: 0), "a session needing input")
    #expect(groups[1].drafts.map(\.text) == ["later"])
    #expect(groups[1].sessionCount == 1)

    let task = SessionGroup(
        parent: .init(id: "github:me/app#20", reference: "#20", title: "API", kind: .task), chat: nil, createdAt: 3,
        children: [.session(3), .session(4)])
    // Creating a worker moves neither the session nor its group.
    let pending = try session(
        4, "/p/app", nil,
        [
            "checkout": .object(["kind": .string("new_worker")]),
            "state": .string("creating"), "run": .string("first"), "step": .string("worker"),
        ])
    for subtask in [pending, try session(4, "/p/app", "zeta", live("idle"))] {
        let sessions = [
            try session(3, "/p/app", "rollout", live("idle")), subtask,
            try session(5, "/p/app", "fix", live("working")),
        ]
        #expect(Store.group(sessions)[0].rows.map(\.id) == ["session:5", "session:4", "session:3"])
        #expect(Store.group(sessions, groups: [task])[0].rows.map(\.id) == ["session:5", "group:github:me/app#20"])
    }

    // Epic #10, headed by its chat 7, with its own earlier session 1, a Task's session 2, and parent Task #20
    // (no chat) holding its own session 3 and its subtask's session 4. Each session appears once.
    let epic = SessionGroup(
        parent: .init(id: "github:me/app#10", reference: "#10", title: "Rollout", kind: .epic), chat: 7, createdAt: 1,
        children: [.session(1), .session(2), .group(task)])
    let epicChat = ChatEntry(
        chat: 7,
        subject: .parent(.at("/p/app"), item: SessionItem(id: "github:me/app#10", reference: "#10", title: "Rollout")),
        name: "Rollout")
    let projectChat = ChatEntry(chat: 2, subject: .project(.at("/p/app")), name: "app's Agent")
    let grouped = Store.group(
        [
            try session(1, "/p/app", nil, live("idle")),
            try session(2, "/p/app", "fix", live("idle")),
            try session(3, "/p/app", "api", live("idle")),
            try session(4, "/p/app", "api", live("idle")),
            try session(5, "/p/app", nil, live("working")),
        ], groups: [epic], chats: [projectChat, epicChat])[0]
    #expect(grouped.chat == projectChat, "the project's chat, its first row")
    #expect(grouped.rows.map(\.id) == ["session:5", "group:github:me/app#10"])
    #expect(grouped.rows[1].sessions.map(\.key) == [1, 2, 3, 4], "each once: own first, then children, nested")
    guard case .group(let drawn) = grouped.rows[1], case .group(let nested) = drawn.children[2] else {
        Issue.record("expected the parent Task's group nested in the Epic's")
        return
    }
    #expect(drawn.chat == epicChat, "the Epic's chat heads its group")
    #expect(nested.chat == nil)
    #expect(nested.children.map(\.id) == ["session:3", "session:4"])
    // The list's rows, one per item: the Epic's chat, its sessions a level in, the parent Task's header, and its
    // sessions two levels in. The Epic's rail runs past its children and turns into its last (the Task's header), and
    // stops there: nothing of it beside the Task's sessions; the Task's own rail turns into its last session.
    let lines = drawn.lines(shipped: .whole)
    #expect(
        lines.map(\.id) == [
            "chat:7", "session:1", "session:2", "group:github:me/app#20", "session:3", "session:4",
        ])
    #expect(lines.map(\.depth) == [0, 1, 1, 1, 2, 2])
    #expect(
        lines.map(\.rails) == [
            [], [.through], [.through], [.turn], [.none, .through], [.none, .turn],
        ])
    #expect(lines.map(\.opensGroup) == [true, false, false, true, false, false])
    // Only the very last row closes the outer group: the next row is outside every group.
    #expect(lines.map(\.closesGroup) == [false, false, false, false, false, true])
    // A nested group that isn't the last: the outer rail runs on beside its rows.
    let middle = GroupedSessions(
        parent: drawn.parent, chat: nil, children: [.group(nested), drawn.children[0]])
    #expect(
        middle.lines(shipped: .whole).map(\.rails) == [
            [], [.through], [.beside, .through], [.beside, .turn], [.turn],
        ])
    // Only session 4 shown (the rest filtered out): the nested group stays, as a header over it.
    let onlySubtask = drawn.filtered { $0.key == 4 }
    #expect(onlySubtask?.sessions.map(\.key) == [4])
    #expect(drawn.filtered { _ in false }?.sessions == [], "its chat keeps the Epic's group")
    #expect(nested.filtered { _ in false } == nil, "no session and no chat: gone")
    #expect(grouped.sessionCount == 5)
    // A group with no session here shows for its chat alone, by its own creation; a favorite with nothing running is
    // listed for its chat.
    let chatOnly = Store.group(
        [try session(5, "/p/app", nil, live("working"))], groups: [epic],
        chats: [
            projectChat, epicChat,
            ChatEntry(chat: 3, subject: .project(.at("/p/quiet")), name: "quiet's Agent", favorite: true),
            ChatEntry(chat: 4, subject: .project(.at("/p/old")), name: "old's Agent"),
        ])
    #expect(chatOnly.map(\.name) == ["app", "quiet"], "a favorite is listed; a non-favorite with nothing isn't")
    #expect(chatOnly[0].rows.map(\.id) == ["session:5", "group:github:me/app#10"])
    #expect(chatOnly[1].rows.isEmpty)
    #expect(chatOnly[1].chat?.chat == 3)
    // An Epic's chat with a session lists its project though nothing else does; one never started doesn't.
    let startedChat = ChatEntry(
        chat: 7, subject: epicChat.subject, name: "Rollout", parentKind: .epic,
        session: try session(9, "/p/app", nil, live("working")))
    let started = Store.group([], groups: [epic], chats: [startedChat])
    #expect(started.map(\.name) == ["app"])
    #expect(started[0].rows.map(\.id) == ["group:github:me/app#10"])
    #expect(Store.group([], groups: [epic], chats: [epicChat]).isEmpty)

    let later = Store.group([
        try session(1, "/p/app", nil, live("needs_input")),
        try session(5, "/p/app", nil, ["state": .string("stopped")]),
        try session(6, "/p/app", nil, live("working")),
        try session(4, "/p/site.workers", nil, live("idle")),
        try session(7, "/p/zed", nil, live("needs_input")),
        try session(
            8, "/p/zed", nil,
            [
                "state": .string("failed"), "run": .string("first"), "step": .string("launch"),
                "error": .object(["kind": .string("launch")]), "message": .string("no pi"),
            ]),
    ])
    #expect(later[2].waiting == ProjectGroup.Waiting(needsInput: 1, failed: 1), "each reason counted apart")
    #expect(later.map(\.name) == ["app", "site.workers", "zed"])
    #expect(later[0].sessions.map(\.key) == [6, 5, 1])
    #expect(later[0].waiting.needsInput == 1)
    #expect(later[0].waiting.failed == 0)

    // Threads sit under the project's chat, newest first, apart from the other sessions: the chat's row opens their
    // group, its rail turning into the last. A stopped one isn't shown; with none shown, the chat's row stands alone.
    let threaded = Store.group(
        [
            try session(1, "/p/app", nil, live("idle"), thread: true),
            try session(2, "/p/app", "fix", live("idle")),
            try session(3, "/p/app", nil, ["state": .string("stopped")], thread: true),
            try session(4, "/p/app", nil, live("needs_input"), thread: true),
        ], chats: [projectChat])[0]
    #expect(threaded.threads.map(\.key) == [4, 3, 1])
    #expect(threaded.sessions.map(\.key) == [2])
    #expect(threaded.sessionCount == 4)
    #expect(threaded.waiting.needsInput == 1, "a thread waiting counts")
    let shown = threaded.chatLines { $0.state != .stopped }
    #expect(shown.map(\.id) == ["chat:2", "session:4", "session:1"])
    #expect(shown.map(\.rails) == [[], [.through], [.turn]])
    #expect(shown.map(\.opensGroup) == [true, false, false])
    #expect(shown.map(\.closesGroup) == [false, false, true])
    let alone = threaded.chatLines { _ in false }
    #expect(alone.map(\.id) == ["chat:2"] && alone[0].opensGroup == false)
    #expect(later[0].chatLines { _ in true }.isEmpty, "no chat, no lines")

    // A project counts its unread sessions, threads, and chats, a parent's too. An unread chat shows its project with
    // nothing else there, so what the app's icon counts can be found.
    let unread = { (status: String) -> [String: JSON] in live(status).merging(["unread": .bool(true)]) { $1 } }
    let counted = Store.group(
        [
            try session(1, "/p/app", nil, unread("idle"), thread: true),
            try session(2, "/p/app", "fix", unread("working")),
            try session(3, "/p/app", "other", live("needs_input")),
        ], groups: [epic],
        chats: [
            projectChat,
            ChatEntry(
                chat: epicChat.chat, subject: epicChat.subject, name: "Epic", parentKind: .epic,
                session: try session(8, "/p/app", nil, unread("idle"))),
            ChatEntry(
                chat: 9, subject: .project(.at("/p/old")), name: "old's Agent",
                session: try session(9, "/p/old", nil, unread("idle"))),
        ])
    #expect(counted.map(\.name) == ["app", "old"])
    #expect(counted.map(\.unread) == [3, 1])

    // The session picker: needing input, drafts, working, then idle; the latest
    // activity first in each (a session's last status change, a draft's last edit, whatever their keys); stopped and
    // stopping sessions aren't offered, nor an existing session's prompt draft.
    let active = { (status: String, at: Int64) -> [String: JSON] in
        ["state": .string("live"), "status": .string(status), "active_at": .integer(at), "clients": .integer(0)]
    }
    let draft = { (key: String, at: Int64) throws -> Draft in
        try JSON.object([
            "key": .string(key), "text": MessageText("later").json, "updated_at": .integer(at),
            "project": ProjectRef.at("/p/new").json,
            "target": .object([
                "kind": .string("new_session"), "project": DraftProject.at("/p/new").json,
                "checkout": .object(["kind": .string("new_worker")]), "runtime": .string("sandbox"),
                "gates": Gates.defaults.json,
            ]),
        ]).decode(Draft.self)
    }
    let boxDraft = try JSON.object([
        "key": .string("box"), "text": MessageText("typing").json, "updated_at": .integer(999),
        "target": .object(["kind": .string("session"), "session": .integer(1)]),
    ]).decode(Draft.self)
    let picked = Store.switchable(
        [
            try session(1, "/p/app", nil, active("idle", 10)),
            try session(2, "/p/app", nil, active("working", 5)),
            try session(3, "/p/app", nil, ["state": .string("stopped")]),
            try session(4, "/p/site", nil, active("needs_input", 50)),
            try session(5, "/p/app", nil, active("stopping", 90)),
            // Idle like session 1 and older by key, but active later: listed before it.
            try session(0, "/p/app", nil, active("idle", 20)),
            try session(9, "/p/zed", nil, active("needs_input", 40)),
        ],
        drafts: [try draft("d1", 7), try draft("d2", 8), boxDraft])
    #expect(
        picked.map(\.id) == [
            "session:4", "session:9", "draft:d2", "draft:d1", "session:2", "session:0", "session:1",
        ])
    #expect(picked[2].project == .at("/p/new"), "a draft's project is its new session's")

    // Unread sessions and chats come before everything seen, a session needing input too, in the same order among
    // themselves; a chat is one of them, running or not.
    let missed = { (fields: [String: JSON]) in fields.merging(["unread": .bool(true)]) { $1 } }
    let unreadFirst = Store.switchable(
        [
            try session(1, "/p/app", nil, active("needs_input", 90)),
            try session(2, "/p/app", nil, missed(active("idle", 10))),
            try session(3, "/p/app", nil, missed(active("idle", 20))),
            try session(4, "/p/app", nil, missed(active("needs_input", 5))),
            try session(5, "/p/app", nil, active("working", 80)),
            try session(6, "/p/app", nil, missed(["state": .string("stopped")])),
        ],
        drafts: [try draft("d1", 7)],
        chats: [
            ChatEntry(
                chat: 1, subject: .app, name: "Assistant",
                session: try session(7, "/p/app", nil, missed(["state": .string("stopped")])), messageAt: 95),
            projectChat,
            ChatEntry(
                chat: 3, subject: .project(.at("/p/site")), name: "site's Agent",
                session: try session(8, "/p/site", nil, missed(active("working", 1)))),
        ])
    #expect(
        unreadFirst.map(\.id) == [
            "session:4", "chat:3", "session:3", "session:2", "chat:1", "session:1", "draft:d1", "session:5", "chat:2",
        ])

    // After the unread, whatever their flag, a flag's priority decides: high first, normal as without one, low last. One
    // that isn't running is offered while it's flagged.
    let flagged = { (priority: String?, fields: [String: JSON]) in
        var flag: [String: JSON] = ["key": .string("a")]
        flag["kind"] = priority.map {
            .object(["name": .string("A"), "color": .string("red"), "priority": .string($0)])
        }
        return fields.merging(["flag": .object(flag)]) { $1 }
    }
    let prioritized = Store.switchable(
        [
            try session(1, "/p/app", nil, active("needs_input", 90)),
            try session(2, "/p/app", nil, flagged("high", ["state": .string("stopped")])),
            try session(3, "/p/app", nil, flagged("high", active("idle", 20))),
            try session(4, "/p/app", nil, missed(active("idle", 5))),
            try session(5, "/p/app", nil, missed(flagged("low", ["state": .string("stopped")]))),
            try session(6, "/p/app", nil, ["state": .string("stopped")]),
            try session(7, "/p/app", nil, flagged("low", active("needs_input", 99))),
            try session(9, "/p/app", nil, flagged("normal", active("working", 50))),
            try session(10, "/p/app", nil, active("working", 60)),
            try session(11, "/p/app", nil, flagged(nil, active("idle", 50))),
        ], drafts: [try draft("d1", 7)],
        chats: [
            ChatEntry(
                chat: 3, subject: .project(.at("/p/site")), name: "site's Agent",
                session: try session(8, "/p/site", nil, flagged("high", active("working", 1))))
        ])
    #expect(
        prioritized.map(\.id) == [
            "session:4", "session:5", "chat:3", "session:3", "session:2", "session:1", "draft:d1", "session:10",
            "session:9", "session:11", "session:7",
        ])
}

/// A project's groups and loose sessions share one order, newest first by creation, and a group's place is its own: its
/// children's sessions starting and going away leave the project's top-level rows where they were.
@Test func aGroupKeepsItsPlaceAsItsSessionsComeAndGo() throws {
    func session(_ key: SessionKey, createdAt: Int64) throws -> SessionEntry {
        try JSON.object([
            "key": .integer(Int64(key)), "kind": .string("session"), "project": ProjectRef.at("/p/app").json,
            "runtime": .string("sandbox"), "reviewers": .array([.object(["kind": .string("follow")])]),
            "gates": Gates.defaults.json,
            "created_at": .integer(createdAt), "updated_at": .integer(createdAt),
            "checkout": .object(["kind": .string("worker"), "name": .string("w\(key)")]), "state": .string("stopped"),
        ]).decode(SessionEntry.self)
    }
    let item = SessionItem(id: "github:me/app#10", reference: "#10", title: "Epic")
    let chat = ChatEntry(chat: 7, subject: .parent(.at("/p/app"), item: item), name: "Epic", parentKind: .epic)
    func rows(_ sessions: [SessionEntry], group children: [SessionKey], createdAt: UInt64, chats: [ChatEntry])
        -> [String]
    {
        let group = SessionGroup(
            parent: .init(id: item.id, reference: "#10", title: "Epic", kind: .epic), chat: chats.first?.chat,
            createdAt: createdAt, children: children.map(SessionGroup.Child.session))
        return Store.group(sessions, groups: [group], chats: chats).flatMap(\.rows).map(\.id)
    }
    // Loose sessions from before and after the Epic's chat (created at 200). Keys count up from the daemon's start, so
    // they're far from the times.
    let older = try session(1, createdAt: 100)
    let newer = try session(2, createdAt: 300)
    let first = try session(3, createdAt: 400)
    let second = try session(4, createdAt: 500)
    let placed = ["session:2", "group:github:me/app#10", "session:1"]
    #expect(rows([older, newer], group: [], createdAt: 200, chats: [chat]) == placed, "only its chat")
    #expect(rows([older, newer, first], group: [3], createdAt: 200, chats: [chat]) == placed, "its first session")
    #expect(rows([older, newer, first, second], group: [3, 4], createdAt: 200, chats: [chat]) == placed, "another")
    #expect(rows([older, newer, first], group: [3], createdAt: 200, chats: [chat]) == placed, "the newest removed")
    // Only a new top-level row goes above it.
    let latest = try session(5, createdAt: 600)
    #expect(
        rows([older, newer, first, latest], group: [3], createdAt: 200, chats: [chat]) == ["session:5"] + placed)
    // No chat: the daemon gives its oldest session's creation, and a newer one doesn't move it.
    let early = try session(6, createdAt: 200)
    #expect(rows([older, newer, early], group: [6], createdAt: 200, chats: []) == placed)
    #expect(rows([older, newer, early, second], group: [6, 4], createdAt: 200, chats: []) == placed)
}

/// What the host leaves to a Mac app to show: its text, and what a tap acts on, as a push carries it.
@Test func decodesALocalNotification() throws {
    guard case .notification(.show(let local)) = try decoder.decode(Incoming.self, from: fixture("notification.json"))
    else {
        Issue.record("not a notification")
        return
    }
    #expect(local.title == "Fix login" && local.subtitle == "app · #12")
    #expect(local.body.contains("wasn't deleted"))
    guard case .show(let shown) = try local.payload.decode(PushPayload.self) else {
        Issue.record("nothing to act on")
        return
    }
    #expect(shown.session == 7 && shown.chat == 3 && shown.at == 5)
    #expect(shown.action == .open && shown.action.category == "open")
    #expect(NotificationReply(shown, .tapped, host: shown.host) == .open(.chat(3, session: 7)))
    let handled = #"{"type": "notification", "notification": {"kind": "handled", "host": "h", "session": 7, "at": 5}}"#
    #expect(
        try decoder.decode(Incoming.self, from: Data(handled.utf8))
            == .notification(.handled(host: "h", session: 7, at: 5)))
}

@Test func decodesDrafts() throws {
    let lines = try decoder.decode([Incoming].self, from: fixture("drafts.json"))
    guard lines.count == 3, case .drafts(let all) = lines[0], case .draft(let changed) = lines[1],
        case .draft(let gone) = lines[2]
    else {
        Issue.record("not all of them, a change, and one that's gone: \(lines)")
        return
    }
    // A live session's composer, and a session not created yet with its project.
    #expect(all.revision == 12 && all.drafts.map(\.key) == ["composer-7", "new-1"])
    let (box, new) = (all.drafts[0], all.drafts[1])
    #expect(box.session == 7 && box.text == "and then" && box.images == [] && box.project == nil)
    #expect(new.session == nil && new.project == ProjectRef(id: 1, name: "app", path: "/Users/me/Projects/app"))
    #expect(
        new.target
            == NewSession(
                project: .known(1, host: "0123456789abcdef0123456789abcdef"), checkout: .newWorker, runtime: .sandbox,
                item: SessionItem(id: "github:me/app#12", reference: "#12", title: "Fix login")
            ).target)
    #expect(new.images == [DraftImage(id: "0f3a", mimeType: "image/png", size: 2048)])
    guard case .kept(let draft) = changed.now else {
        Issue.record("not kept: \(changed.now)")
        return
    }
    #expect(draft.key == box.key && draft.text == "and then look" && changed.revision == 13)
    #expect(gone == DraftAnswer(.gone(draft: "composer-7", session: 7), revision: 14))
}

@Test func decodesSessionsAndReplies() throws {
    guard case .sessions(let list) = try decoder.decode(Incoming.self, from: fixture("sessions.json")) else {
        Issue.record("not a session list")
        return
    }
    let sessions = list.sessions
    // Every state: live (with a composer draft), one waiting for its new worker for a tracker item, creating, a failed
    // new worker with its protected files, a stopped one in a worker, a failed resume, and three whose worker's deletion
    // goes on, failed, or left files.
    #expect(sessions.map(\.key) == [7, 8, 9, 10, 11, 12, 14, 15, 16])
    #expect(sessions[6].state == .deleting && sessions[6].waitReason == nil)
    guard case .deleteFailed(let why) = sessions[7].state else {
        Issue.record("a failed deletion: \(sessions[7].state)")
        return
    }
    #expect(why.contains("Permission denied") && sessions[7].waitReason == .failed)
    guard case .clearFailed(let left) = sessions[8].state else {
        Issue.record("files left: \(sessions[8].state)")
        return
    }
    #expect(left.contains(".deleted/left-1") && sessions[8].waitReason == .failed)
    #expect(sessions[8].workspace == "/Users/me/Projects/app.workers/left", "what a retry names")
    let live = sessions[0]
    #expect(live.live?.status == .working)
    #expect(live.live?.piFile == "/Users/me/.config/pi/agent/sessions/--app--/s.jsonl")
    #expect(live.title == "Fix login")
    #expect(live.checkout == .worker(name: "fix-login"))
    #expect(live.project == ProjectRef(id: 1, name: "app", path: "/Users/me/Projects/app"))
    #expect(live.hasDraft && !sessions[4].hasDraft, "absent: none")
    #expect(live.messageAt == 1_700_000_000_500, "when its conversation last moved")
    #expect(sessions[1].messageAt == nil, "none before its first message")
    #expect(live.messagesWaiting == 2, "other agents' messages its pi doesn't have yet")
    #expect(sessions[1].messagesWaiting == 0, "absent: none")
    #expect(live.unread && !sessions[1].unread, "absent: read")
    #expect(sessions[4].stage == .ready && live.stage == nil, "absent: on no workflow entity")
    #expect(
        live.previews == PreviewsMark(newest: PreviewRevisionRef(preview: 3, revision: 2), unseen: true, changes: 4))
    #expect(sessions[1].previews == nil, "absent: its agent showed nothing")
    let kind = SessionFlagKind(key: "on_hold", name: "On Hold", short: "Hold", color: .yellow, priority: .low)
    let onHold = SessionFlag(key: "on_hold", kind: kind, note: "waiting for the review\nthen merge")
    #expect(live.flag == onHold && sessions[1].flag == nil)
    #expect(onHold.text == "On Hold: waiting for the review\nthen merge")
    #expect(onHold.summary == "waiting for the review", "a list's one line")
    #expect(try decoder.decode(SessionFlag.self, from: JSONEncoder().encode(onHold)) == onHold)
    // Its kind is gone: the note is still there.
    #expect(SessionFlag(key: "on_hold", kind: nil, note: "later").text == "Removed Flag: later")
    #expect(SessionFlag(key: "on_hold", kind: kind).text == "On Hold")
    #expect(sessions[1].state == .creating(run: .first, step: .title))
    #expect(sessions[1].checkout == .newWorker)
    // A first run's chosen model and level until it launches; nothing chosen is pi's defaults.
    #expect(sessions[1].choice == .defaults)
    #expect(
        sessions[2].choice
            == ModelChoice(model: .exact(ModelRef(provider: "anthropic", id: "claude-sonnet-4")), thinking: .high))
    #expect(sessions[1].workspace == nil)
    #expect(sessions[1].item == SessionItem(id: "github:me/app#12", reference: "#12", title: "Fix login"))
    // The daemon's groups: Epic #10, headed by its chat 3, with its own session 7 and its Task's session 8.
    #expect(list.groups.count == 1)
    #expect(list.groups[0].parent.kind == .epic)
    #expect(list.groups[0].parent.reference == "#10")
    #expect(list.groups[0].chat == 3)
    #expect(list.groups[0].createdAt == 1_793_330_000_000, "its chat's")
    #expect(list.groups[0].keys == [7, 8, 9, 10], "its own, its Task's, and a parent Task's group, nested")
    guard case .group(let nested) = list.groups[0].children[2] else {
        Issue.record("expected a nested group")
        return
    }
    #expect(nested.parent.kind == .task)
    #expect(nested.chat == nil)
    // The chats: the app's (never used), the favorite project's (running in session 13, which isn't in `sessions`),
    // and the Epic's.
    #expect(list.chats.map(\.name) == ["Assistant", "app's agent", "Login rework"])
    #expect(list.chats[0].subject == .app)
    #expect(list.chats[0].session == nil && list.chats[0].messageAt == nil)
    // Only a parent's chat has gates (Epic #10's, driven unattended); the app's and a project's have none.
    #expect(list.chats[0].gates == nil)
    #expect(list.chats[1].gates == nil)
    #expect(list.chats[2].gates == Gates(plan: false, submit: false, ship: false))
    // Each chat's models: the followed default, or the ones the user chose (the project's chat's level).
    #expect(list.chats[0].models == .piDefault)
    #expect(list.chats[1].models.chosen == .own(ModelChoice(thinking: .high)))
    #expect(list.chats[1].models.choice == ModelChoice(thinking: .high))
    #expect(list.chats[1].models.default == ModelChoice(thinking: .low), "what following would give")
    #expect(list.chats[2].models.chosen == .default && list.chats[2].models.choice == ModelChoice(thinking: .low))
    #expect(sessions[0].gates == .defaults)
    #expect(list.chats[1].subject == .project(ProjectRef(id: 1, name: "app", path: "/Users/me/Projects/app")))
    #expect(list.chats[1].favorite)
    #expect(list.chats[1].session?.key == 13 && list.chats[1].live != nil)
    #expect(!sessions.contains { $0.key == 13 }, "a chat's session is listed only with its chat")
    #expect(list.chats[2].subject.rotates == false)
    #expect(sessions[2].state == .creating(run: .first, step: .launch))
    #expect(sessions[2].checkout == .source)
    guard case .failed(.first, .worker, .worker(let files?), let message) = sessions[3].state else {
        Issue.record("a failed new worker: \(sessions[3].state)")
        return
    }
    #expect(files.files == [".pi/settings.json"])
    #expect(files.target == String(repeating: "a", count: 40))
    #expect(message.contains("protected files"))
    #expect(sessions[4].state == .stopped)
    #expect(sessions[4].checkout == .worker(name: "done"))
    guard case .failed(.resume, .launch, .timedOut, _) = sessions[5].state else {
        Issue.record("a failed resume: \(sessions[5].state)")
        return
    }

    let projects = try decoder.decode(Projects.self, from: fixture("projects.json"))
    #expect(projects.favorites.map(\.name) == ["app"])
    #expect(projects.favorites[0].unavailable == nil)
    #expect(projects.recent[0].unavailable?.contains("configured project folder") == true)
    let history = try decoder.decode(ProjectHistory.self, from: fixture("project-sessions.json"))
    #expect(history.hasMore)
    #expect(
        history.sessions == [
            .session(key: 11, title: "Fix login", checkout: .worker(name: "fix-login"), updatedAt: 5),
            .archived(
                key: 14, title: "Old work", worker: "old-work", updatedAt: 4,
                flag: SessionFlag(
                    key: "on_hold",
                    kind: .init(
                        key: "on_hold", name: "On Hold", short: "Hold", color: .yellow, priority: .low),
                    note: "waiting for the review\nthen merge")),
            .file(
                file: "/Users/me/.config/pi/agent/sessions/--app--/old.jsonl", title: nil, checkout: .source,
                updatedAt: 3),
            .chat(chat: 4, name: "Endless chats", parent: .epic, updatedAt: 2),
        ])
    guard case .ready(let check) = try decoder.decode(WorkerDeleteReply.self, from: fixture("worker-delete-check.json"))
    else {
        Issue.record("no check")
        return
    }
    let bare = { (state: String) in
        try JSON.object(["state": .string(state)]).decode(WorkerDeleteReply.self)
    }
    #expect(try bare("deleting") == .deleting)
    #expect(try bare("gone") == .gone)
    #expect(check.worker.name == "fix-login")
    #expect(check.sessions.map(\.now) == [.working, .stopped, .stopped])
    #expect(check.sessions.map(\.fate) == [.archived, .archived, .removed])
    #expect(check.sessions.map(\.unsent) == [false, false, true])
    #expect(check.chat?.name == "Fix login", "the parent's chat moves to History")
    #expect(check.chat?.now == .idle)
    #expect(check.leftovers.review?.number == 12)
    guard case .listed(let files, total: 5) = check.leftovers.changes else {
        Issue.record("\(check.leftovers.changes)")
        return
    }
    #expect(files.map(\.path) == ["src/login.rs", "docs/sign-in.md"])
    #expect(files.map(\.change) == [.changed, .renamed(from: "docs/login.md")])
    #expect(check.leftovers.commits == .unreadable(message: "bad object HEAD"))
    guard case .array(let seen) = check.seen["sessions"] else {
        Issue.record("\(check.seen)")
        return
    }
    #expect(seen.map { $0["key"] } == [.integer(7), .integer(15)], "sent back as it came")
    #expect(check.children.map(\.reference) == ["#13"], "a parent's children's workers go with it")
    #expect(check.children.first?.unfinished == true)
    #expect(check.children.first?.sessions.first?.now == .needsInput)
    guard case .listed(let commits, total: 1) = check.children.first?.leftovers.commits else {
        Issue.record("no commits")
        return
    }
    #expect(commits.map(\.hash) == ["abc1234"])
    let workers = try #require(
        try JSONDecoder().decode(JSON.self, from: fixture("project-workers.json"))["workers"]?.decode(
            [ProjectWorker].self))
    #expect(workers.map(\.name) == ["fix-login"])
    #expect(workers[0].itemID == "github:me/app#12")

    let replies = try lines("replies.jsonl").map { try decoder.decode(Incoming.self, from: $0) }
    #expect(replies[0] == .reply(.ok(id: .string("r1"), data: .object([:]))))
    guard case .reply(.ok(.number(2), let data)) = replies[1] else {
        Issue.record("reply 2")
        return
    }
    #expect(data["session"]?["key"] == .integer(8))
    #expect(replies[2] == .reply(.failed(id: .string("r3"), error: "no live session 9")))
    #expect(
        replies[3] == .reply(.failed(id: .string("r4"), error: "that question was already answered or expired")))
}

@Test func unknownVariantsFailLoudly() {
    let line = Data(#"{"type":"change","session":1,"seq":1,"change":{"op":"teleport"}}"#.utf8)
    #expect(throws: (any Error).self) { try decoder.decode(Incoming.self, from: line) }
}

@Test func requestsEncodeTheWireShape() throws {
    let encoded = try JSONEncoder().encode(
        Request.sessionAnswer(7, question: "q1", answer: QuestionAnswer(.deny, reason: "later")).json(id: "x"))
    let back = try decoder.decode(JSON.self, from: encoded)
    #expect(back["type"]?.string == "session.answer")
    #expect(back["session"] == .integer(7))
    #expect(String(decoding: encoded, as: UTF8.self).contains(#""session":7"#), "integers encode without a fraction")
    #expect(back["question"]?.string == "q1")
    #expect(back["answer"]?["answer"]?.string == "deny")
    #expect(back["answer"]?["reason"]?.string == "later")
    let yes = Request.sessionApprove(7, question: "q1").json(id: "x")
    #expect(yes["type"]?.string == "session.approve" && yes["session"] == .integer(7))
    #expect(yes["question"]?.string == "q1" && yes["answer"] == nil, "the host knows what it gives")
    let send = Request.sessionSend(7, messageID: "m1", text: "hi", mode: .followUp, draft: nil).json(id: "y")
    #expect(send["mode"]?.string == "follow_up")
    #expect(send["message_id"]?.string == "m1")
    #expect(send["draft"] == nil)
    #expect(
        Request.sessionSend(7, messageID: "m2", text: "", mode: .prompt, draft: "d9").json(id: "y")["draft"]?.string
            == "d9")
    let attach = Request.draftAttach(
        key: "d1", image: "i9", target: .session(7), mimeType: "image/png", data: Data([1, 2, 3]), at: 4
    ).json(id: "a")
    #expect(attach["type"]?.string == "draft.attach")
    #expect(attach["image"]?.string == "i9")
    #expect(attach["data"]?.string == "AQID")
    #expect(attach["mime_type"]?.string == "image/png")
    #expect(Request.draftDetach(key: "d1", image: "i1").json(id: "a")["image"]?.string == "i1")
    #expect(Request.draftImage(key: "d1", image: "i1").json(id: "a")["type"]?.string == "draft.image")
    let target = NewSession(
        project: .at("/p/app"), checkout: .worker("fix"), runtime: .host,
        item: SessionItem(id: "github:o/r#1", reference: "#1", title: "T")
    ).target
    let save = Request.draftSave(key: "d1", target: target, text: "go", at: 5).json(id: "s")
    #expect(save["type"]?.string == "draft.save")
    #expect(save["draft"]?.string == "d1")
    #expect(save["at"] == .integer(5))
    #expect(save["target"]?["kind"]?.string == "new_session")
    #expect(save["target"]?["checkout"] == .object(["kind": .string("worker"), "name": .string("fix")]))
    #expect(save["target"]?["runtime"]?.string == "host")
    #expect(save["target"]?["item"]?["reference"]?.string == "#1")
    #expect(save["target"]?["choice"]?["reviewers"]?[0]?["kind"]?.string == "follow")
    #expect(save["target"]?["gates"] == Gates.defaults.json)
    // Gates: a session's, the whole set, and a chat's, only the changed ones.
    let unattended = Gates(plan: false, submit: false, ship: false)
    let sessionGates = Request.sessionSetGates(7, unattended).json(id: "g")
    #expect(sessionGates["type"]?.string == "session.set_gates")
    #expect(sessionGates["session"] == .integer(7))
    #expect(sessionGates["gates"]?["ship"] == .bool(false))
    let chatGates = Request.chatSetGates(3, [.plan: true]).json(id: "g")
    #expect(chatGates["type"]?.string == "chat.set_gates")
    #expect(chatGates["chat"] == .integer(3))
    #expect(chatGates["gates"] == .object(["plan": .bool(true)]))
    let reviewer = Reviewer.fixed(.exact(ModelRef(provider: "faux", id: "review")), .high)
    let update = Request.sessionChoose(7, ModelChoice(reviewer: reviewer)).json(id: "review")
    #expect(update["reviewers"]?[0]?["model"]?["id"]?.string == "review")
    #expect(update["reviewers"]?[0]?["thinking"]?.string == "high")
    // A chosen model and level travel with the target, and back.
    var chosen = NewSession(project: .at("/p/app"))
    chosen.choice = ModelChoice(model: .exact(ModelRef(provider: "faux", id: "faux-2")), thinking: .low)
    let choice = Request.draftRetarget(key: "d1", target: chosen.target).json(id: "r")["target"]?["choice"]
    #expect(choice?["model"]?["id"]?.string == "faux-2")
    #expect(choice?["thinking"]?.string == "low")
    #expect(
        try JSON.object([
            "kind": .string("new_session"), "project": DraftProject.at("/p/app").json,
            "checkout": .object(["kind": .string("new_worker")]), "runtime": .string("sandbox"),
            "choice": choice ?? .null, "gates": Gates.defaults.json,
        ]).decode(DraftTarget.self) == chosen.target)
    // Model requests: listing for a session or a target, and a complete choice (a live session's or a failed run's).
    #expect(Request.modelsList(.prompt(.session(3))).json(id: "m")["session"] == .integer(3))
    #expect(
        Request.modelsList(.prompt(.target(chosen.target))).json(id: "m")["target"]?["kind"]?.string == "new_session")
    let choose = Request.sessionChoose(3, ModelChoice(thinking: .high)).json(id: "m")
    #expect(choose["type"]?.string == "session.choose")
    #expect(choose["thinking"]?.string == "high" && choose["model"] == nil)
    let exact = Request.sessionChoose(3, ModelChoice(model: .exact(ModelRef(provider: "faux", id: "faux-1"))))
        .json(id: "m")
    #expect(exact["model"] == .object(["provider": .string("faux"), "id": .string("faux-1")]))
    #expect(exact["id"]?.string == "m", "the request's id, not the model's")
    // A chat's models: its list, its own choice, and following the default again.
    #expect(Request.modelsList(.prompt(.chat(4))).json(id: "m")["chat"] == .integer(4))
    #expect(Request.modelsList(.settings).json(id: "m")["settings"]?.string == "models")
    let commands = Request.commandsList(.session(3)).json(id: "c")
    #expect(commands["type"]?.string == "commands.list" && commands["session"] == .integer(3))
    let followed = ChatModelsView(chosen: .default, default: ModelChoice(thinking: .high)).followed
    let chatChoice = Request.chatChoose(4, .own(ModelChoice(thinking: .low)), over: followed).json(id: "m")
    #expect(chatChoice["over"]?["thinking"]?.string == "high")
    #expect(ChatModelsView(chosen: .own(.defaults), default: .defaults).followed == nil)
    #expect(chatChoice["type"]?.string == "chat.choose" && chatChoice["chat"] == .integer(4))
    let own = chatChoice["models"]?["choice"]
    #expect(chatChoice["models"]?["kind"]?.string == "own")
    #expect(own?["thinking"]?.string == "low" && own?["reviewers"]?[0]?["kind"]?.string == "follow")
    let following = Request.chatChoose(4, .default, over: nil).json(id: "m")
    #expect(following["models"] == .object(["kind": .string("default")]) && following["over"] == nil)
    #expect(
        Request.draftSave(key: "d2", target: .session(7), text: "x", at: 1).json(id: "s")["target"]
            == .object(["kind": .string("session"), "session": .integer(7)]))
    let refresh = Request.credentialsRefresh(.named(["GH"]), wait: true).json(id: "c")
    #expect(refresh["type"]?.string == "credentials.refresh")
    #expect(refresh["secrets"] == .object(["kind": .string("named"), "names": .array([.string("GH")])]))
    #expect(refresh["wait"] == .bool(true))
    #expect(Request.credentialsRefresh(.all, wait: false).json(id: "c")["secrets"] == .object(["kind": .string("all")]))
    #expect(Request.credentialsList.json(id: "c")["type"]?.string == "credentials.list")
    #expect(Request.credentialsCancel.json(id: "c")["type"]?.string == "credentials.cancel")
    let create = Request.sessionCreate(draft: "d1", expected: chosen.target).json(id: "c")
    #expect(create["type"]?.string == "session.create")
    #expect(create["draft"]?.string == "d1")
    #expect(create["expected"] == chosen.target.json)
    #expect(Request.projectOpen(project: "/p").json(id: "o")["type"]?.string == "project.open")
    #expect(
        Request.draftRetarget(key: "d1", target: NewSession(project: .at("/p/app")).target).json(id: "r")["target"]?[
            "checkout"] == .object(["kind": .string("new_worker")]))
    let retry = Request.sessionRetry(3, approve: "abc").json(id: "r")
    #expect(retry["type"]?.string == "session.retry")
    #expect(retry["approve"]?.string == "abc")
    #expect(Request.sessionResume(3).json(id: "r")["type"]?.string == "session.resume")
    let file = Request.sessionResumeFile(project: 4, file: "/s.jsonl").json(id: "r")
    #expect(file["type"]?.string == "session.resume" && file["session"] == nil && file["file"]?.string == "/s.jsonl")
    #expect(Request.sessionRename(3, title: "x").json(id: "r")["title"]?.string == "x")
    let mark = Request.sessionMarkUnread(3).json(id: "u")
    #expect(mark["type"]?.string == "session.mark_unread" && mark["session"]?.uint64 == 3)
    let flag = Request.sessionFlag(3, kind: "on_hold", note: "later").json(id: "f")
    #expect(flag["type"]?.string == "session.flag" && flag["kind"]?.string == "on_hold")
    #expect(flag["note"]?.string == "later" && flag["session"]?.uint64 == 3)
    #expect(Request.sessionClearFlag(3).json(id: "c")["type"]?.string == "session.clear_flag")
    let replace = Request.sessionReplaceFlag(kind: "on_hold", with: "monitoring").json(id: "r")
    #expect(replace["type"]?.string == "session.replace_flag" && replace["with"]?.string == "monitoring")
    #expect(Request.sessionReplaceFlag(kind: "on_hold", with: nil).json(id: "r")["with"] == nil)
    let restart = Request.sessionRestart(3, interrupt: true).json(id: "s")
    #expect(restart["type"]?.string == "session.restart" && restart["session"]?.uint64 == 3)
    #expect(restart["interrupt"] == .bool(true))
    let compact = Request.sessionCompact(3).json(id: "c")
    #expect(compact["type"]?.string == "session.compact" && compact["session"]?.uint64 == 3)
    #expect(Request.projectSessions(project: 4, before: 20, limit: nil).json(id: "r")["before"] == .integer(20))
    let shown = TrustNeeded(
        about: .fnox, source: "/r", repository: 7, asked: .anotherRepository, grants: ["a", "b"], added: ["a", "b"],
        resources: .init(pi: [], mcpServers: []))
    let trust = Request.trustDecide(workspace: "/r/app", shown, decision: .declined).json(id: "t")
    #expect(trust["type"]?.string == "trust.decide")
    #expect(trust["workspace"]?.string == "/r/app" && trust["source"]?.string == "/r")
    #expect(trust["about"]?.string == "fnox" && trust["repository"]?.uint64 == 7)
    #expect(trust["decision"]?.string == "declined")
    #expect(trust["grants"] == .array([.string("a"), .string("b")]))
}

/// A start the daemon refused for trust: the question's contents, with the grants not trusted yet marked new.
@Test func decodesTrustNeeded() throws {
    let json = #"""
        {"about":"folder","source":"/r","repository":3,"asked":"another_repository","grants":["sandbox.presets \"rust\"","sandbox.presets \"swift\""],
         "added":["sandbox.presets \"swift\""],"resources":{"pi":[".pi/extensions"],"mcp_servers":["docs"]}}
        """#
    let needed = try JSONDecoder().decode(TrustNeeded.self, from: Data(json.utf8))
    #expect(needed.about == .folder && needed.source == "/r")
    #expect(needed.repository == 3 && needed.asked == .anotherRepository)
    #expect(needed.resources.pi == [".pi/extensions"])
    #expect(needed.resources.mcpServers == ["docs"])
    #expect(needed.isNew(#"sandbox.presets "swift""#))
    #expect(!needed.isNew(#"sandbox.presets "rust""#))
    let firstTime = TrustNeeded(
        about: .repository, source: "/r", repository: 1, asked: .firstTime, grants: ["a"], added: ["a"],
        resources: .init(pi: [], mcpServers: []))
    #expect(!firstTime.isNew("a"), "nothing is new when nothing was trusted")
    #expect(CreateOutcome.trustNeeded(needed).created == nil)
    #expect(throws: Connection.RequestError.self) { try CreateOutcome.trustNeeded(needed).session() }
}

@Test func contentBlocksAreTyped() throws {
    let content: JSON = try JSONDecoder().decode(
        JSON.self,
        from: Data(
            #"""
            [{"type":"text","text":"look\n[Image converted from image/heic to image/png.]"},
             {"type":"image","image":3,"mime_type":"image/png"},
             {"type":"thinking","thinking":"hm"},
             {"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}},
             {"type":"future"}]
            """#.utf8))
    let blocks = ContentBlock.blocks(of: content)
    #expect(blocks.text() == "look", "pi's image notes are dropped")
    #expect(blocks.images.map(\.id) == [3])
    guard case .toolCall(let id, let name, let arguments) = blocks[3] else {
        Issue.record("not a tool call")
        return
    }
    #expect(id == "c1" && name == "bash" && arguments["command"]?.string == "ls")
    guard case .other = blocks[4] else {
        Issue.record("unknown blocks pass through")
        return
    }
    #expect(ContentBlock.blocks(of: .string("plain")).text() == "plain")
}

@Test func imagesArriveAsReferences() throws {
    let snapshot = try decodeSnapshot("snapshot-images.json")
    guard case .user(let user) = snapshot.items.first else {
        Issue.record("not a user item")
        return
    }
    let refs = user.blocks.images
    #expect(refs.map(\.id) == [1])
    #expect(refs.first?.mimeType == "image/png")
    guard case .tool(let tool) = snapshot.items.last else {
        Issue.record("not a tool item")
        return
    }
    #expect(tool.truncated, "an image-only output offers the full output")

    guard case .reply(.ok(_, let data)) = try decoder.decode(Incoming.self, from: fixture("image.json")) else {
        Issue.record("not a reply")
        return
    }
    let image = try data.decode(ImageData.self)
    #expect(image.mimeType == "image/png")
    #expect(image.bytes == Data(base64Encoded: "AAAA"))

    let request = Request.sessionImage(8, image: 1).json(id: "c9")
    #expect(request["type"]?.string == "session.image")
    #expect(request["image"] == .integer(1))
}

private func decodeSnapshot(_ name: String) throws -> Snapshot {
    guard case .snapshot(let snapshot) = try decoder.decode(Incoming.self, from: fixture(name)) else {
        throw UnknownVariant(kind: "fixture", value: name)
    }
    return snapshot
}

@Test func tailnetSessionUsesSystemProxiesAndNoRequestTimeout() {
    let configuration = WebSocketTransport.configuration()
    #expect(configuration.connectionProxyDictionary == nil, "system proxy settings apply, as for any app")
    #expect(configuration.timeoutIntervalForRequest.isInfinite)
    #expect(configuration.timeoutIntervalForResource.isInfinite)
    #expect(!configuration.waitsForConnectivity)
}

@Test func proxyDescriptions() {
    #expect(WebSocketTransport.describeProxies([]) == "none")
    #expect(WebSocketTransport.describeProxies([[kCFProxyTypeKey: kCFProxyTypeNone]]) == "none")
    #expect(
        WebSocketTransport.describeProxies([
            [kCFProxyTypeKey: kCFProxyTypeHTTP, kCFProxyHostNameKey: "proxy.lan", kCFProxyPortNumberKey: 8080],
            [kCFProxyTypeKey: kCFProxyTypeNone],
        ]) == "http:proxy.lan:8080,none")
    #expect(
        WebSocketTransport.describeProxies([
            [
                kCFProxyTypeKey: kCFProxyTypeAutoConfigurationURL,
                kCFProxyAutoConfigurationURLKey: URL(string: "http://wpad/wpad.dat")!,
            ]
        ]) == "pac:http://wpad/wpad.dat")
}

@Test func pingHandlerCalledTwiceResumesOnce() async {
    // URLSession called sendPing's handler twice when a daemon restart dropped the connection mid-ping, which
    // crashed the app (CheckedContinuation resumed twice).
    let alive = await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
        let once = WebSocketTransport.Once(continuation)
        #expect(once.resume(returning: true))
        #expect(!once.resume(returning: false), "only the winning callback should log a ping outcome")
    }
    #expect(alive)
}

@Test func diagnosticsKeepNetworkCodesWithoutSensitiveDetails() {
    let underlying = NSError(
        domain: NSPOSIXErrorDomain, code: 60,
        userInfo: [NSLocalizedDescriptionKey: "secret underlying description"])
    let error = NSError(
        domain: NSURLErrorDomain, code: NSURLErrorTimedOut,
        userInfo: [
            NSLocalizedDescriptionKey: "secret message",
            NSURLErrorFailingURLErrorKey: URL(string: "https://user:password@example.com/private")!,
            NSUnderlyingErrorKey: underlying,
        ])
    #expect(Diagnostics.failure(error) == "NSURLErrorDomain:-1001 <- NSPOSIXErrorDomain:60")
    #expect(Diagnostics.failure(Connection.RequestError.refused("secret daemon reply")) == "daemon_refused")
    #expect(Diagnostics.failure(Connection.RequestError.badReply("secret payload")) == "bad_reply")
    #expect(Diagnostics.failure(Connection.RequestError.notSent) == "not_sent")
    #expect(Diagnostics.failure(Connection.RequestError.unconfirmed) == "unconfirmed")
    #expect(Diagnostics.failure(WebSocketTransport.WebSocketError.refused("secret URL")) == "websocket_open_failed")
    #expect(Diagnostics.failure(WebSocketTransport.WebSocketError.closed) == "websocket_closed")
}

/// A line that didn't decode logs its type and where it failed: array positions and field names, never a value or a key
/// the daemon made up.
@Test func decodeFailuresNameWhereTheyFailedWithoutContent() throws {
    struct Call: Decodable { let actions: [String] }
    struct Line: Decodable {
        let type: String
        let items: [Call]
        let colors: [String: Int]?
    }
    let decode = { (json: String) -> String in
        let line = Data(json.utf8)
        do {
            _ = try JSONDecoder().decode(Line.self, from: line)
            return "decoded"
        } catch {
            return Diagnostics.decoding(error, line: line)
        }
    }
    #expect(
        decode(#"{"type":"snapshot","items":[{"actions":[]},{"secret":"text"}]}"#)
            == "type=snapshot missing items[1].actions")
    #expect(
        decode(#"{"type":"snapshot","items":[{"actions":["a", 7]}]}"#)
            == "type=snapshot type_mismatch items[0].actions[1]")
    #expect(
        decode(#"{"type":"snapshot","items":[],"colors":{"my secret.md":"x"}}"#)
            == "type=snapshot type_mismatch colors.?")
    #expect(decode(#"{"type":"a secret","items":[1]}"#) == "type=? type_mismatch items[0]")
    #expect(decode("not json") == "type=? invalid")
}

@Test func decodesTrackerReplies() throws {
    let replies = try lines("tracker.jsonl")
    guard case .ready(.github?, let items, let problems) = try decoder.decode(TrackerListing.self, from: replies[0])
    else {
        Issue.record("not a ready GitHub listing")
        return
    }
    #expect(problems.isEmpty)
    #expect(items.map(\.reference) == ["#473", "#208", "#9", "#12", "#10", "#77", "#12"])
    // Found by a reference while a worker is for it: the worker named; the rest have none.
    #expect(items[6].worker == "/p/r.workers/12-fix-login")
    #expect(items.prefix(6).allSatisfy { $0.worker == nil })
    // On the board: its board page, read with it; elsewhere none.
    #expect(items[0].boardURL == "https://github.com/users/o/projects/2?pane=issue&itemId=304435234")
    #expect(items[1].boardURL == nil)
    #expect(items[0].prompt == "/task #473 Tracker issues for creation ")
    #expect(items[3].prompt == "#12 Tracker issues for creation ", "unclassified: the agent decides")
    #expect(items[5].kind == .pullRequest)
    #expect(items[5].prompt == "/pr #77 Tracker issues for creation ")
    #expect(items[0].kind == .task(parent: .epic(reference: "#208", title: "Sessions")))
    #expect(items[0].status == .set(name: "In Progress", lifecycle: .inProgress))
    #expect(items[0].priority == "High")
    #expect(items[0].createdAt == "2026-11-30T09:50:59Z")
    #expect(items[1].kind == .epic)
    #expect(items[1].priority == nil)
    #expect(items[2].kind == .task(parent: .none))
    #expect(items[2].status == .unset)
    #expect(items[3].kind == .unclassified)
    #expect(items[4].status == .set(name: "Triage", lifecycle: nil))

    #expect(
        try decoder.decode(TrackerListing.self, from: replies[1])
            == .workflowsOff(path: "/h/.config/piton/config.toml"))
    #expect(try decoder.decode(TrackerListing.self, from: replies[2]) == .noTracker(.absent))
    #expect(
        try decoder.decode(TrackerListing.self, from: replies[3])
            == .noTracker(.disabled(path: "/r/.piton/config.toml")))
    guard case .ready(.linear?, let found, let failed) = try decoder.decode(TrackerListing.self, from: replies[4])
    else {
        Issue.record("not a ready Linear search")
        return
    }
    #expect(failed.count == 1, "the forge failed, the tracker read")
    #expect(found.map(\.reference) == ["ALE-7"])
    guard case .ready(nil, let pulls, _) = try decoder.decode(TrackerListing.self, from: replies[5]) else {
        Issue.record("not a forge-only listing")
        return
    }
    #expect(pulls.map(\.kind) == [.pullRequest])
    #expect(found[0].kind == .task(parent: .epic(reference: nil, title: "Probes")))
    #expect(found[0].status == .set(name: "In Progress", lifecycle: .inReview))
}

@Test func encodesTrackerRequests() {
    let priority = Request.trackerIssues(project: 4, list: .priority).json(id: "1")
    #expect(priority["type"]?.string == "tracker.issues")
    #expect(priority["project"] == .integer(4))
    #expect(priority["list"]?.string == "priority")
    #expect(Request.trackerIssues(project: 4, list: .recent).json(id: "2")["list"]?.string == "recent")
    let search = Request.trackerSearch(project: 4, query: "#473").json(id: "3")
    #expect(search["type"]?.string == "tracker.search")
    #expect(search["query"]?.string == "#473")
}

@Test func diagnosticsBoundUnderlyingErrorChains() {
    var error = NSError(domain: NSPOSIXErrorDomain, code: 60)
    for _ in 0..<10 {
        error = NSError(domain: NSURLErrorDomain, code: -1001, userInfo: [NSUnderlyingErrorKey: error])
    }
    #expect(Diagnostics.failure(error).components(separatedBy: " <- ").count == 3)
}
