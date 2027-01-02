import Foundation

/// A `view` connection to the daemon: request/reply, the session list, and watched sessions.
///
/// One `Connection` is one transport. When it drops, `events` finishes; make a new connection and re-watch each
/// session with `resume(_:)` and the model it had, which gets a catch-up or a fresh snapshot.
public actor Connection {
    public enum Event: Sendable, Hashable {
        /// The session list (after `subscribeSessions`, then on every change).
        case sessions(SessionList)
        /// Every draft (after `subscribeSessions`, and again when this connection fell behind).
        case drafts(DraftList)
        /// One draft changed: after `drafts`, in the order of their count, none left out.
        case draft(DraftAnswer)
        /// Daemon-wide state (after `subscribeSessions`, then on every change).
        case daemon(DaemonState)
        /// A line about a board or a page that's watched.
        case work(WorkUpdate)
        /// Everything that came before the reply to a change of the user's work was yielded (`changeWork`).
        case reached(UInt64)
        /// A watched session's model changed.
        case session(SessionModel)
        /// A watched session's stream had a gap or an unknown item; it's being re-watched for a snapshot.
        case resyncing(SessionKey)
        /// What a watched session's widgets show changed.
        case context(ContextLine)
        /// The host asks this Mac app to show a notification itself, or to take one back.
        case notification(LocalNotification)
        /// A probe is out on a silent connection and hasn't answered within `Liveness.unresponsiveAfter`.
        case unresponsive
        /// The daemon was heard again after `unresponsive`.
        case responsive
    }

    public enum RequestError: Error, Equatable, CustomStringConvertible {
        /// The daemon refused the request.
        case refused(String)
        /// The connection was gone before the request was written: the daemon never got it.
        case notSent
        /// The request was written, and the connection died before its reply: the daemon may or may not have applied it.
        case unconfirmed
        case badReply(String)

        public var description: String {
            switch self {
            case .refused(let message): message
            case .notSent: "not applied: the connection to Piton dropped"
            case .unconfirmed: "the connection to Piton dropped before it confirmed this"
            case .badReply(let detail): "unexpected reply: \(detail)"
            }
        }

        /// Whether the connection was lost: the request may go again on the next one.
        public var isLost: Bool {
            switch self {
            case .notSent, .unconfirmed: true
            case .refused, .badReply: false
            }
        }
    }

    private let transport: any Transport
    private let diagnostics: Diagnostics
    /// Told what the host answered about a draft, before the request that asked returns (`changeDraft`).
    private let draftAnswered: @MainActor @Sendable (DraftAnswer) -> Void
    private var nextID = 0
    /// The last mark put into `events` (`changeWork`).
    private var mark: UInt64 = 0
    private var waiting: [RequestID: CheckedContinuation<JSON, Error>] = [:]
    /// When each waiting request was made, for the reply's latency in diagnostics.
    private var sentAt: [RequestID: ContinuousClock.Instant] = [:]
    /// The requests written to the transport and still waiting: one lost with the connection is `unconfirmed`, one not
    /// written yet is `notSent`.
    private var written: Set<RequestID> = []
    /// When each waiting request was written, for `Liveness.overdue`.
    private var writtenAt: [RequestID: ContinuousClock.Instant] = [:]
    private let liveness: Liveness
    /// When the daemon was last heard: a line, or transfer progress.
    private var heard = ContinuousClock.now
    /// Until when a large write holds the probe back: a message goes out whole, and a probe waits behind it, whether or
    /// not the transport reports bytes moving while it's written.
    private var writingUntil: ContinuousClock.Instant?
    /// Until when a request whose reply may be large (an image) holds the probe back, for a transport that never
    /// reports bytes moving.
    private var replyUntil: ContinuousClock.Instant?
    private var lastTraffic = Traffic()
    /// Whether the transport has reported bytes moving: then the reply's own progress keeps it alive, and the reply's
    /// flat hold doesn't apply.
    private var trafficReported = false
    /// Whether the last probe is out unanswered past `Liveness.unresponsiveAfter` (`Event.unresponsive` was sent).
    private var silent = false
    private var models: [SessionKey: SessionModel] = [:]
    private var limits: [SessionKey: Int] = [:]
    private var finished = false
    private let continuation: AsyncStream<Event>.Continuation
    public nonisolated let events: AsyncStream<Event>
    /// Requests in the order they were made, written by one task: separate writes could reach the daemon in any order,
    /// and two messages to pi would then arrive swapped.
    private let outgoing: AsyncStream<(id: RequestID, line: Data)>.Continuation

    /// Opens a connection over `transport` and sends the hello. `client` names this client in the daemon's log; `device`
    /// decides which client settings the host sends it.
    public init(
        transport: any Transport, client: String, device: ClientDevice, diagnosticID: String = UUID().uuidString,
        liveness: Liveness = Liveness(), draftAnswered: @escaping @MainActor @Sendable (DraftAnswer) -> Void = { _ in }
    ) async throws {
        self.transport = transport
        self.liveness = liveness
        self.draftAnswered = draftAnswered
        diagnostics = Diagnostics(id: diagnosticID)
        let (events, continuation) = AsyncStream<Event>.makeStream()
        self.events = events
        self.continuation = continuation
        let (lines, outgoing) = AsyncStream<(id: RequestID, line: Data)>.makeStream()
        self.outgoing = outgoing
        diagnostics.record("rpc.hello_sending")
        try await transport.send(JSONEncoder().encode(viewHello(client: client, device: device)))
        diagnostics.record("rpc.hello_sent")
        Task { await self.readLoop() }
        Task { await self.writeLoop(lines) }
        Task { await self.livenessLoop() }
    }

    /// Checks that the daemon still answers within `Liveness.answer`, reporting `unresponsive` when it takes longer than
    /// `Liveness.unresponsiveAfter`; a dead connection is closed and `events` finishes.
    public func probe(reason: String) async -> Bool {
        await probeQuietly(reason: reason)
    }

    /// Whether the connection is still open.
    public var isOpen: Bool { !finished }

    // MARK: Liveness

    /// The daemon answered: whatever was silent isn't.
    private func hear() {
        heard = .now
        if silent {
            silent = false
            diagnostics.record("liveness.responsive", detail: .info)
            continuation.yield(.responsive)
        }
    }

    /// Probes when the connection goes quiet or a reply is overdue (`Liveness`), and closes it when the probe isn't
    /// answered. Ends with the connection.
    private func livenessLoop() async {
        while !finished {
            let traffic = await transport.traffic()
            if traffic != lastTraffic {
                lastTraffic = traffic
                heard = .now
            }
            // Where the transport reports bytes moving, a large reply shows its own progress as it arrives: its flat hold
            // applies only to a transport whose counts never move, so it never delays noticing a connection that died
            // just after a large request (the phone, 2026-12-11 11:18:57). A write's hold always applies: whether the
            // counts move during one message's write isn't known.
            let reported = traffic.sent > 0 || traffic.received > 0
            if reported && !trafficReported {
                trafficReported = true
                diagnostics.record("liveness.traffic_reported", detail: .info)
            }
            let holds = [writingUntil, trafficReported ? nil : replyUntil].compactMap { $0 }
            let oldest = writtenAt.values.min()
            let check = liveness.next(now: .now, heard: heard, waitingSince: oldest, busyUntil: holds.max())
            switch check {
            case .wait(let until):
                // Short sleeps, so a transfer's progress and new requests are noticed.
                let step = min(ContinuousClock.now.duration(to: until), .milliseconds(500))
                try? await Task.sleep(for: max(step, .milliseconds(10)))
            case .probe:
                await probeQuietly(reason: oldest.map { $0 >= heard ? "overdue" : "idle" } ?? "idle")
            }
        }
    }

    /// One probe: reports `unresponsive` when it takes longer than `unresponsiveAfter`, and the transport closes itself
    /// when it fails.
    @discardableResult
    private func probeQuietly(reason: String) async -> Bool {
        // From the probe, not from when the task gets to run: a busy machine can start it late.
        let due = ContinuousClock.now + liveness.unresponsiveAfter
        let flag = Task {
            try? await Task.sleep(until: due, clock: .continuous)
            guard !Task.isCancelled else { return }
            self.markSilent()
        }
        let alive = await transport.probe(within: liveness.answer, reason: reason)
        flag.cancel()
        if alive {
            hear()
        } else {
            diagnostics.record("liveness.dead reason=\(reason)", detail: .info)
        }
        return alive
    }

    private func markSilent() {
        guard !finished, !silent else { return }
        silent = true
        diagnostics.record("liveness.unresponsive", detail: .info)
        continuation.yield(.unresponsive)
    }

    /// What holds the probe back.
    private enum Hold { case writing, reply }

    /// Holds the probe back while a large transfer takes its time.
    private func holdProbe(for duration: Duration, _ hold: Hold) {
        let until = ContinuousClock.now + duration
        switch hold {
        case .writing: writingUntil = max(writingUntil ?? until, until)
        case .reply: replyUntil = max(replyUntil ?? until, until)
        }
    }

    public func close() async {
        diagnostics.record("rpc.close_requested pending_requests=\(waiting.count)")
        await transport.close()
    }

    // MARK: Requests

    /// Sends `request` and waits for its reply's data.
    @discardableResult
    public func send(_ request: Request) async throws -> JSON {
        guard !finished else { throw RequestError.notSent }
        if request.hasLargeReply { holdProbe(for: liveness.largeReply, .reply) }
        nextID += 1
        let id = "c\(nextID)"
        let json = request.json(id: id)
        let line = try JSONEncoder().encode(json)
        let started = ContinuousClock.now
        // Only the request type: other fields can carry message text or paths.
        let type = json["type"]?.string ?? "unknown"
        diagnostics.record("rpc.request id=\(id) type=\(type)")
        return try await withCheckedThrowingContinuation { continuation in
            waiting[.string(id)] = continuation
            sentAt[.string(id)] = started
            outgoing.yield((.string(id), line))
        }
    }

    /// Sends a request that can change a draft. What the host answers about it is told first, so whoever waits for the
    /// request never goes on with a draft that's older than the answer.
    private func changeDraft(_ request: Request) async throws -> JSON {
        let reply = try await send(request)
        if let answer = try DraftAnswer(reply: reply) { await draftAnswered(answer) }
        return reply
    }

    private func writeLoop(_ lines: AsyncStream<(id: RequestID, line: Data)>) async {
        for await (id, line) in lines {
            // Marked written before it goes: a drop while it's being written may leave it applied.
            if waiting[id] != nil {
                written.insert(id)
                writtenAt[id] = .now
            }
            // A large message goes out whole, and a probe waits behind it.
            holdProbe(for: liveness.allowance(forWriting: line.count), .writing)
            do {
                try await transport.send(line)
                diagnostics.record("rpc.written id=\(Self.name(id))")
            } catch {
                diagnostics.record("rpc.write_failed request=\(Self.name(id)) error=\(Diagnostics.failure(error))")
                fail(id, with: RequestError.notSent)
            }
        }
    }

    public func sessions() async throws -> [SessionEntry] {
        try await sessionList().sessions
    }

    public func sessionList() async throws -> SessionList {
        try decode(try await send(.sessionsList), as: SessionList.self)
    }

    public func subscribeSessions() async throws {
        try await send(.sessionsSubscribe)
    }

    /// Changes one setting (see `Request.settingsSet`); returns the new state.
    @discardableResult
    public func setSetting(
        _ scope: SettingScope, _ key: String, to value: JSON, target: SettingTarget = .file(local: nil)
    ) async throws -> DaemonState {
        try decode(
            try await send(.settingsSet(scope: scope, key: key, value: value, target: target))["state"],
            as: DaemonState.self)
    }

    /// Changes one entry of a per-entry setting in its file (see `Request.settingsEntry`); returns the new state.
    @discardableResult
    public func changeSettingEntry(
        _ scope: SettingScope, _ key: String, entry: String, file: SettingPlacement, change: SettingEntryChange
    ) async throws -> DaemonState {
        try decode(
            try await send(.settingsEntry(scope: scope, key: key, entry: entry, file: file, change: change))["state"],
            as: DaemonState.self)
    }

    /// Changes bindings in the client file's keymap blocks, in one write; returns the new state.
    @discardableResult
    public func editKeyboard(_ edits: [KeymapBlockEdit]) async throws -> DaemonState {
        try decode(try await send(.keyboardEdit(edits))["state"], as: DaemonState.self)
    }

    /// Switches host logging until the policy expires or the daemon restarts; returns the new state.
    @discardableResult
    public func setLogging(_ policy: LoggingPolicy) async throws -> DaemonState {
        try decode(try await send(.daemonLogging(policy))["state"], as: DaemonState.self)
    }

    /// Every project under the daemon's workspace roots, in their folders.
    public func workspaceTree() async throws -> WorkspaceTree {
        try decode(try await send(.workspacesTree), as: WorkspaceTree.self)
    }

    /// One list (a creation route tab) of `project`'s tracker's open items that no worker is for yet, or why it offers
    /// none.
    public func trackerIssues(project: ProjectID, list: TrackerList) async throws -> TrackerListing {
        try decode(try await send(.trackerIssues(project: project, list: list)), as: TrackerListing.self)
    }

    /// The open items of `project`'s tracker that `query` finds: the item a reference (`#12`, `ENG-12`) names, or a
    /// text search.
    public func searchTracker(project: ProjectID, query: String) async throws -> TrackerListing {
        try decode(try await send(.trackerSearch(project: project, query: query)), as: TrackerListing.self)
    }

    /// A project chosen for a new session, by its folder: the repository's trust question first, or what the flow does next.
    public func openProject(_ project: String) async throws -> ProjectOpen {
        try decode(try await send(.projectOpen(project: project)), as: ProjectOpen.self)
    }

    /// Opens the chat of `subject` (found, or saved now): its id. No pi starts.
    public func openChat(_ subject: ChatSubject) async throws -> ChatID {
        try decode(try await send(.chatOpen(subject))["chat"], as: ChatID.self)
    }

    /// Stops a chat's session; its next message resumes it.
    public func stopChat(_ chat: ChatID) async throws {
        try await send(.chatStop(chat))
    }

    /// Changes which workflow gates wait for the user in a chat; kept until changed.
    public func setChatGates(_ chat: ChatID, _ changes: [Gates.Gate: Bool]) async throws {
        try await send(.chatSetGates(chat, changes))
    }

    /// Sets a chat's models: its own, kept across its sessions until changed, or the followed default.
    public func chooseChatModels(_ chat: ChatID, _ models: ChatModels, over: ModelChoice? = nil) async throws {
        try await send(.chatChoose(chat, models, over: over))
    }

    /// Clear Context: whether the chat started a new session (false when it had nothing to clear).
    public func clearChat(_ chat: ChatID) async throws -> Bool {
        try await send(.chatClear(chat))["cleared"] == .bool(true)
    }

    /// Lists a chat in History again.
    public func restoreChat(_ chat: ChatID) async throws {
        _ = try await send(.chatRestore(chat))
    }

    /// Deletes a chat in History for good, with its conversation.
    public func deleteChat(_ chat: ChatID) async throws {
        _ = try await send(.chatDelete(chat))
    }

    /// A chat's essential memory.
    public func chatMemory(_ chat: ChatID) async throws -> MemoryView {
        try decode(try await send(.chatMemory(chat)), as: MemoryView.self)
    }

    /// Changes one memory entry, as the user: the memory after.
    public func changeChatMemory(_ chat: ChatID, _ change: MemoryChange) async throws -> MemoryView {
        try decode(try await send(.chatMemoryChange(chat, change))["memory"], as: MemoryView.self)
    }

    /// The exchange memory entry `entry` cites; nil for one the user wrote.
    public func chatMemorySource(_ chat: ChatID, entry: UInt32) async throws -> MemoryExchange? {
        guard let turn = try await send(.chatMemorySource(chat, entry: entry))["turn"] else { return nil }
        return try decode(turn, as: MemoryExchange.self)
    }

    /// Sends a message to a chat: its session starts on the first one. Repeating it with the same id (after a lost
    /// reply) reaches pi only once. The session it went to, or the trust question.
    @discardableResult
    public func sendToChat(
        _ chat: ChatID, messageID: String, text: MessageText, mode: SendMode = .prompt, draft: String? = nil
    ) async throws -> ChatSent {
        let reply = try await changeDraft(.chatSend(chat, messageID: messageID, text: text, mode: mode, draft: draft))
        let sent = try decode(reply, as: ChatSent.self)
        switch sent {
        case .session(let session, _):
            // A message to the chat's running session: its session's reply, with the point its state shows it at.
            return .session(session, at: reply["sent"].flatMap(Self.point))
        case .trustNeeded:
            return sent
        }
    }

    /// A `session.send` reply's point: the view and change whose state shows the message.
    private static func point(_ reply: JSON) -> ResumePoint? {
        guard let view = reply["view"]?.uint64, let seq = reply["seq"]?.uint64 else { return nil }
        return ResumePoint(view: view, seq: seq)
    }

    /// Saves a prompt box's text under `key`: creates, saves, or (empty) deletes the draft. The draft as the host keeps
    /// it: this one, a newer one from another device, or nil (deleted).
    public func saveDraft(key: String, target: DraftTarget, text: MessageText, at: UInt64) async throws -> Draft? {
        let reply = try await changeDraft(.draftSave(key: key, target: target, text: text, at: at))
        guard let draft = reply["draft"] else { return nil }
        return try decode(draft, as: Draft.self)
    }

    /// Adds image `image` to a draft (creating it for `target` when needed): the draft as kept. Sent again with the same
    /// id, it adds nothing.
    public func attachImage(
        key: String, image: String, target: DraftTarget, mimeType: String, data: Data, at: UInt64
    ) async throws -> Draft {
        let reply = try await changeDraft(
            .draftAttach(key: key, image: image, target: target, mimeType: mimeType, data: data, at: at))
        return try decode(reply["draft"], as: Draft.self)
    }

    /// Removes one image from a draft: the draft as kept, or nil when it's gone (nothing left in it).
    public func detachImage(key: String, image: String) async throws -> Draft? {
        let reply = try await changeDraft(.draftDetach(key: key, image: image))
        guard let draft = reply["draft"] else { return nil }
        return try decode(draft, as: Draft.self)
    }

    /// One image of a draft, with its data.
    public func draftImage(key: String, image: String) async throws -> ImageData {
        try decode(try await send(.draftImage(key: key, image: image)), as: ImageData.self)
    }

    /// Changes what a new session's draft is for.
    public func retargetDraft(key: String, target: DraftTarget) async throws {
        _ = try await changeDraft(.draftRetarget(key: key, target: target))
    }

    /// Creates a session from a saved new-session draft, or says the repository needs the user's trust first.
    public func create(draft: String, expected: DraftTarget) async throws -> CreateOutcome {
        let reply = try await changeDraft(.sessionCreate(draft: draft, expected: expected))
        if let needed = reply["trust_needed"] {
            return .trustNeeded(try decode(needed, as: TrustNeeded.self))
        }
        if let chat = reply["chat"] {
            return .chat(try decode(chat, as: ChatID.self))
        }
        return .created(try decode(reply["session"], as: SessionEntry.self))
    }

    /// Creates a host session in `project` and sends `prompt` at once: what tests that need a running pi use. The title
    /// comes from an item so the title model isn't needed.
    public func start(project: String, runtime: SessionRuntime = .host, title: String = "test", prompt: String)
        async throws
        -> CreateOutcome
    {
        let key = UUID().uuidString
        let item = SessionItem(id: "linear:issue:test-\(key)", reference: nil, title: title)
        let target = NewSession(project: .path(project), checkout: .source, runtime: runtime, item: item).target
        guard
            let saved = try await saveDraft(
                key: key, target: target, text: MessageText(prompt), at: UInt64(Date().timeIntervalSince1970 * 1000))
        else { throw RequestError.badReply("missing saved draft") }
        // The host answers with the project's number. This helper creates a fresh key, never an existing draft.
        return try await create(draft: key, expected: saved.target)
    }

    public func retry(_ session: SessionKey, approve: String? = nil) async throws {
        try await send(.sessionRetry(session, approve: approve))
    }

    public func resume(_ session: SessionKey) async throws {
        try await send(.sessionResume(session))
    }

    /// Resumes a project's pi session file that no record has; returns the session it becomes.
    public func resume(project: ProjectID, file: String) async throws -> SessionEntry {
        try decode(try await send(.sessionResumeFile(project: project, file: file))["session"], as: SessionEntry.self)
    }

    public func discard(_ session: SessionKey) async throws {
        try await send(.sessionDiscard(session))
    }

    public func rename(_ session: SessionKey, title: String) async throws {
        try await send(.sessionRename(session, title: title))
    }

    public func markUnread(_ session: SessionKey) async throws {
        try await send(.sessionMarkUnread(session))
    }

    public func flag(_ session: SessionKey, kind: String, note: String) async throws {
        try await send(.sessionFlag(session, kind: kind, note: note))
    }

    public func clearFlag(_ session: SessionKey) async throws {
        try await send(.sessionClearFlag(session))
    }

    public func replaceFlag(_ kind: String, with: String?) async throws {
        try await send(.sessionReplaceFlag(kind: kind, with: with))
    }

    /// The models a session can use, and what it starts with. Before a session runs, the host lists them where its
    /// sessions run: the first list in a project takes a few seconds.
    public func models(for target: ModelsFor) async throws -> ModelList {
        try decode(try await send(.modelsList(target)), as: ModelList.self)
    }

    /// The commands a prompt box offers after a `/`. Before a session runs, the host looks them up where its sessions run: the
    /// first list in a project takes a few seconds.
    public func commands(for place: PromptPlace) async throws -> [PromptCommand] {
        try decode(try await send(.commandsList(place)), as: CommandList.self).commands
    }

    public func choose(_ session: SessionKey, _ choice: ModelChoice) async throws {
        try await send(.sessionChoose(session, choice))
    }

    /// Sets which workflow gates wait for the user in a session, live or stopped. A chat's session follows its chat's.
    public func setGates(_ session: SessionKey, _ gates: Gates) async throws {
        try await send(.sessionSetGates(session, gates))
    }

    /// Does something to one of a live session's MCP servers. The reply says pi took it; the context says how it ended.
    public func mcpServer(_ session: SessionKey, _ server: String, _ action: McpServerAction) async throws {
        try await send(.sessionMcpServer(session, server: server, action))
    }

    /// Opens, resets, or stops one of a live session's project apps. A reset's reply says it began; the context says the rest.
    public func projectApp(_ session: SessionKey, _ name: String, _ action: ProjectAppAction) async throws {
        try await send(.sessionProjectApp(session, name: name, action))
    }

    public func delete(_ session: SessionKey) async throws {
        try await send(.sessionDelete(session))
    }

    public func delete(project: ProjectID, file: String) async throws {
        try await send(.sessionDeleteFile(project: project, file: file))
    }

    public func workerDeleteCheck(_ path: String) async throws -> WorkerDeleteReply {
        try decode(try await send(.workerDeleteCheck(path: path)), as: WorkerDeleteReply.self)
    }

    /// Keeps a worker whose deletion failed.
    public func keepWorker(_ path: String) async throws {
        try await send(.workerKeep(path: path))
    }

    /// Tries again to remove what's left of a deleted worker's files: answered once it began.
    public func clearWorker(_ path: String) async throws {
        try await send(.workerClear(path: path))
    }

    /// Deletes a worker the user confirmed from `check`: answered once the host accepted it.
    public func deleteWorker(_ check: WorkerDeleteCheck, deleteSessions: Bool) async throws -> WorkerDeleteOutcome {
        let reply = try await send(
            .workerDelete(path: check.worker.path, seen: check.seen, deleteSessions: deleteSessions))
        guard let refused = reply["refused"] else { return .accepted }
        if refused["kind"]?.string == "changed" { return .changed }
        return .refused(reply["message"]?.string ?? refused["kind"]?.string ?? "refused")
    }

    public func projects() async throws -> Projects {
        try decode(try await send(.projectsList), as: Projects.self)
    }

    /// Adds `project` to the host's favorites or removes it; the projects as they are after.
    public func setFavorite(_ project: String, _ favorite: Bool) async throws -> Projects {
        try decode(try await send(.projectFavorite(project: project, favorite: favorite)), as: Projects.self)
    }

    public func projectWorkers(_ project: ProjectID) async throws -> [ProjectWorker] {
        try decode(try await send(.projectWorkers(project: project))["workers"], as: [ProjectWorker].self)
    }

    /// A page of `project`'s stopped sessions, older than `before` (the last page's oldest `updatedAt`) when given.
    public func projectHistory(_ project: ProjectID, before: UInt64? = nil, limit: Int? = nil) async throws
        -> ProjectHistory
    {
        try decode(
            try await send(.projectSessions(project: project, before: before, limit: limit)), as: ProjectHistory.self)
    }

    /// Records the user's answer to a question `workspace` asked; refused when the repository or its grants changed since.
    public func decideTrust(workspace: String, _ needed: TrustNeeded, _ decision: TrustDecision) async throws {
        try await send(.trustDecide(workspace: workspace, needed, decision: decision))
    }

    /// Watches a session from a snapshot.
    public func watch(_ session: SessionKey, limit: Int? = nil) async throws {
        limits[session] = limit
        models[session] = SessionModel(session: session)
        try await send(.sessionWatch(session, from: nil, limit: limit))
    }

    /// Watches a session with a model kept from earlier (another connection, or an earlier watch): the daemon catches
    /// it up in one line, or sends a snapshot when it can't.
    public func resume(_ model: SessionModel, limit: Int? = nil) async throws {
        limits[model.session] = limit
        models[model.session] = model
        try await send(.sessionWatch(model.session, from: model.resumePoint, limit: limit))
    }

    public func unwatch(_ session: SessionKey) async throws {
        models[session] = nil
        try await send(.sessionUnwatch(session))
    }

    public func model(_ session: SessionKey) -> SessionModel? {
        models[session]
    }

    /// Loads older items into the watched model, and returns the page; the model with it comes as an event, as every
    /// change does. Nil when the model has nothing older (no model, or no more history).
    public func loadEarlier(_ session: SessionKey, limit: Int? = nil) async throws -> ConversationHistory? {
        guard let model = models[session], model.hasMore || !model.items.isEmpty else { return nil }
        // Before the first loaded item, or the view's first id when it has none (a chat's new session).
        let page = try decode(
            try await send(.conversationHistory(session, before: model.earliest, limit: limit)),
            as: ConversationHistory.self)
        models[session]?.prepend(page)
        if let model = models[session] { continuation.yield(.session(model)) }
        return page
    }

    /// Loads older items into the watched model until it has `item`, and yields the model once, with them all. False when
    /// the conversation doesn't go back to it.
    public func load(_ session: SessionKey, through item: ItemID) async throws -> Bool {
        var loaded = false
        defer { if loaded, let model = models[session] { continuation.yield(.session(model)) } }
        while let model = models[session], model.hasMore, model.earliest > item {
            let page = try decode(
                try await send(.conversationHistory(session, before: model.earliest, limit: Self.widePage)),
                as: ConversationHistory.self)
            guard !page.items.isEmpty else { break }
            models[session]?.prepend(page)
            loaded = true
        }
        return models[session]?.items.contains { $0.id == item } ?? false
    }

    /// The entries a page has on the way to an item: as many as the daemon gives at once.
    private static let widePage = 200

    // MARK: The user's work

    public func watch(_ subject: WorkSubject) async throws { _ = try await send(.workWatch(subject)) }

    public func unwatch(_ subject: WorkSubject) async throws { _ = try await send(.workUnwatch(subject)) }

    public func searchItems(_ query: String, in project: ProjectID?) async throws -> [FoundWork] {
        try decode(try await send(.itemsSearch(query: query, project: project)), as: FoundWorkList.self).items
    }

    /// Asks for a change under `key`. The host sends what it changed before its answer, so once `events` reaches the returned
    /// mark (`Event.reached`), whoever follows them has it. Throws a `WorkRefusal` when the host didn't take it.
    public func changeWork(_ change: WorkChange, key: String) async throws -> UInt64 {
        let reply = try await send(.workChange(key: key, change))
        if let refusal = WorkRefusal(reply: reply) { throw refusal }
        mark += 1
        continuation.yield(.reached(mark))
        return mark
    }

    public func revisions(of document: DocumentID) async throws -> [DocumentRevision] {
        try decode(try await send(.documentRevisions(document)), as: DocumentRevisionList.self).revisions
    }

    public func text(of document: DocumentID, revision: Int) async throws -> String {
        let data = try await inPieces { .documentText(document, revision: revision, from: $0) }
        return String(decoding: data, as: UTF8.self)
    }

    public func itemFile(_ content: String) async throws -> Data {
        try await inPieces { .itemFile(content: content, from: $0) }
    }

    public func scratch(of attempt: AttemptID) async throws -> RemovableScratch? {
        try decode(try await send(.attemptScratch(attempt)), as: RemovableScratchReply.self).scratch
    }

    public func removeScratch(of attempt: AttemptID, seen: RemovableScratch) async throws {
        _ = try await send(.attemptRemoveScratch(attempt, seen: seen))
    }

    /// Something too long for one reply, piece by piece.
    private func inPieces(_ request: (Int) -> Request) async throws -> Data {
        var all = Data()
        while true {
            let piece = try decode(try await send(request(all.count)), as: ContentPiece.self)
            all.append(piece.data)
            // An empty piece ends it too: nothing more would come.
            if all.count >= piece.size || piece.data.isEmpty { return all }
        }
    }

    public func searchSessions(_ query: String) async throws -> SearchResults {
        try decode(try await send(.sessionsSearch(query: query)), as: SearchResults.self)
    }

    public func find(_ session: SessionKey, _ sought: TextMatcher) async throws -> [FindMatch] {
        try decode(try await send(.conversationFind(session, sought)), as: FindReply.self).matches
    }

    public func locate(_ session: SessionKey, _ message: MessageRef) async throws -> ItemID? {
        try decode(try await send(.conversationLocate(session, message)), as: LocateReply.self).item
    }

    public func toolOutput(_ session: SessionKey, callID: String) async throws -> JSON {
        try await send(.sessionToolOutput(session, callID: callID))
    }

    public func image(_ session: SessionKey, id: ImageID) async throws -> ImageData {
        try decode(try await send(.sessionImage(session, image: id)), as: ImageData.self)
    }

    public func previews(_ session: SessionKey) async throws -> [Preview] {
        try decode(try await send(.previewsList(session)), as: PreviewList.self).previews
    }

    public func previewPage(_ page: PreviewPageRef) async throws -> Data {
        try decode(try await send(.previewPage(page)), as: PreviewPage.self).data
    }

    /// The number the comment has.
    public func addComment(_ comment: NewPreviewComment) async throws -> Int {
        try decode(try await send(.commentAdd(comment)), as: AddedComment.self).number
    }

    public func editComment(_ of: PreviewCommentRef, text: String) async throws {
        _ = try await send(.commentEdit(of, text: text))
    }

    public func deleteComment(_ of: PreviewCommentRef) async throws { _ = try await send(.commentDelete(of)) }

    public func sendComments(_ preview: PreviewID) async throws { _ = try await send(.commentsSend(preview)) }

    public func fileReview(_ session: SessionKey, question: String) async throws -> [FileDiff] {
        try decode(try await send(.sessionFileReview(session, question: question)), as: FileReview.self).files
    }

    public func toolDiff(_ session: SessionKey, callID: String) async throws -> FileDiff {
        try decode(try await send(.sessionToolDiff(session, callID: callID)), as: FileDiff.self)
    }

    public func files(for place: PromptPlace) async throws -> FileListing {
        try decode(try await send(.filesList(place)), as: FileListing.self)
    }

    public func agents(for place: PromptPlace) async throws -> [ListedAgent] {
        try decode(try await send(.agentsList(place)), as: AgentList.self).agents
    }

    public func find(_ agent: AgentAddress) async throws -> FoundSession? {
        try decode(try await send(.agentFind(agent)), as: FoundAgent.self).found
    }

    public func file(_ session: SessionKey, path: String, preview: Bool) async throws -> FileContent<HighlightedCode> {
        try decode(
            try await send(.sessionFile(session, path: path, preview: preview)),
            as: FileContentReply<HighlightedCode>.self
        ).content
    }

    public func changes(_ session: SessionKey) async throws -> CheckoutChanges {
        try decode(try await send(.sessionChanges(session)), as: CheckoutChanges.self)
    }

    public func changeDiff(
        _ session: SessionKey, path: String, scope: DiffScope, preview: Bool
    ) async throws -> FileContent<CodeDiff> {
        try decode(
            try await send(.sessionChangeDiff(session, path: path, scope: scope, preview: preview)),
            as: FileContentReply<CodeDiff>.self
        ).content
    }

    public func highlight(language: String?, code: String) async throws -> HighlightedCode {
        try decode(try await send(.codeHighlight(language: language, code: code)), as: HighlightedCode.self)
    }

    /// Sends a message. Repeating it with the same `id` (after a lost reply) reaches pi only once.
    @discardableResult
    public func sendMessage(
        _ session: SessionKey, text: MessageText, mode: SendMode = .prompt, id: String = UUID().uuidString,
        draft: String? = nil
    ) async throws -> SentMessage {
        let reply = try await changeDraft(.sessionSend(session, messageID: id, text: text, mode: mode, draft: draft))
        guard reply["disposition"]?.string == "edited" else { return .delivered(at: Self.point(reply)) }
        return .edited(box: try reply["draft"]?.decode(Draft.self))
    }

    public func abort(_ session: SessionKey) async throws {
        try await send(.sessionAbort(session))
    }

    /// Changes a queued message. A refusal (it was sent or removed meanwhile) is an outcome, not an error.
    public func changeQueue(_ session: SessionKey, _ change: QueueChange) async throws -> QueueOutcome {
        let reply = try await changeDraft(.queue(session, change))
        if let refused = reply["refused"] {
            let code = QueueRefusal(rawValue: refused["code"]?.string ?? "") ?? .other
            return .refused(code, message: reply["message"]?.string ?? "refused")
        }
        if reply["gone"] != nil { return .box(nil) }
        guard let draft = reply["draft"] else { return .done }
        return .box(try decode(draft, as: Draft.self))
    }

    public func answer(_ session: SessionKey, question: String, with answer: QuestionAnswer) async throws {
        try await send(.sessionAnswer(session, question: question, answer: answer))
    }

    public func approve(_ session: SessionKey, question: String) async throws {
        try await send(.sessionApprove(session, question: question))
    }

    public func stop(_ session: SessionKey) async throws {
        try await send(.sessionStop(session))
    }

    public func restart(_ session: SessionKey, interrupt: Bool) async throws -> RestartReply {
        try decode(try await send(.sessionRestart(session, interrupt: interrupt)), as: RestartReply.self)
    }

    public func compact(_ session: SessionKey) async throws {
        try await send(.sessionCompact(session))
    }

    public func credentials() async throws -> CredentialListing {
        try decode(try await send(.credentialsList), as: CredentialListing.self)
    }

    public func refreshCredentials(_ secrets: CredentialSecrets, wait: Bool) async throws -> CredentialReply {
        try decode(try await send(.credentialsRefresh(secrets, wait: wait)), as: CredentialReply.self)
    }

    public func cancelCredentialRefresh() async throws {
        try await send(.credentialsCancel)
    }

    public func present(_ user: Presence.User) async throws {
        try await send(.presence(user))
    }

    /// Registers this device for notifications.
    public func register(device: String, _ address: PushAddress) async throws -> Registered {
        try decode(try await send(.devicesRegister(device: device, address)), as: Registered.self)
    }

    public func unregister(device: String) async throws {
        try await send(.devicesUnregister(device: device))
    }

    // MARK: Incoming

    private func readLoop() async {
        let decoder = JSONDecoder()
        do {
            for try await line in transport.lines {
                let incoming: Incoming
                do {
                    incoming = try decoder.decode(Incoming.self, from: line)
                } catch {
                    // Where it failed, never the error's text: that can include daemon-provided content.
                    diagnostics.record(
                        "rpc.decode_failed bytes=\(line.count) \(Diagnostics.decoding(error, line: line))")
                    // A line this client can't read (newer daemon): fail loudly in debug builds, skip otherwise.
                    assertionFailure("undecodable line from piton: \(error)")
                    continue
                }
                handle(incoming)
            }
        } catch {
            diagnostics.record("rpc.read_failed error=\(Diagnostics.failure(error))")
        }
        diagnostics.record("rpc.stream_ended pending_requests=\(waiting.count)")
        finish()
    }

    private func handle(_ incoming: Incoming) {
        hear()
        switch incoming {
        case .reply(.ok(let id, let data)):
            recordReply(id, ok: true)
            settle(id)
            waiting.removeValue(forKey: id)?.resume(returning: data)
        case .reply(.failed(let id, let error)):
            recordReply(id, ok: false)
            settle(id)
            waiting.removeValue(forKey: id)?.resume(throwing: RequestError.refused(error))
        case .sessions(let list):
            diagnostics.record("list.received \(Diagnostics.summary(list))")
            continuation.yield(.sessions(list))
        case .drafts(let all):
            continuation.yield(.drafts(all))
        case .draft(let change):
            continuation.yield(.draft(change))
        case .daemon(let state):
            continuation.yield(.daemon(state))
        case .work(let update):
            continuation.yield(.work(update))
        case .notification(let notification):
            continuation.yield(.notification(notification))
        case .snapshot(let snapshot):
            diagnostics.record(
                "watch.snapshot_received session=\(snapshot.session) seq=\(snapshot.seq) items=\(snapshot.items.count)")
            guard var model = models[snapshot.session] else { return }
            do {
                try model.apply(snapshot)
                models[snapshot.session] = model
                continuation.yield(.session(model))
            } catch {
                resync(snapshot.session)
            }
        case .catchUp(let catchUp):
            diagnostics.record(
                "watch.catch_up_received session=\(catchUp.session) seq=\(catchUp.seq) items=\(catchUp.items.count)")
            guard var model = models[catchUp.session] else { return }
            do {
                try model.apply(catchUp)
                models[catchUp.session] = model
                // One update for the whole catch-up: the conversation redraws once.
                continuation.yield(.session(model))
            } catch {
                resync(catchUp.session)
            }
        case .context(let line):
            guard models[line.session] != nil else { return }
            continuation.yield(.context(line))
        case .change(let line):
            guard var model = models[line.session] else { return }
            // Before its first snapshot (or after a reset) a model takes nothing but the snapshot.
            guard model.resumePoint != nil else { return }
            do {
                try model.apply(line)
                models[line.session] = model
                continuation.yield(.session(model))
            } catch {
                resync(line.session)
            }
        }
    }

    /// A gap or an unknown item: drop the model and ask for a fresh snapshot.
    private func resync(_ session: SessionKey) {
        diagnostics.record("watch.resync session=\(session) seq=\(models[session]?.seq ?? 0)")
        models[session] = SessionModel(session: session)
        continuation.yield(.resyncing(session))
        let limit = limits[session] ?? nil
        Task { try? await self.send(.sessionWatch(session, from: nil, limit: limit)) }
    }

    private func recordReply(_ id: RequestID, ok: Bool) {
        let elapsed = sentAt.removeValue(forKey: id).map { "\($0.duration(to: .now))" } ?? "unknown"
        diagnostics.record("rpc.reply id=\(Self.name(id)) ok=\(ok) elapsed=\(elapsed)")
    }

    private static func name(_ id: RequestID) -> String {
        switch id {
        case .string(let s): s
        case .number(let n): String(n)
        }
    }

    private func settle(_ id: RequestID) {
        written.remove(id)
        writtenAt[id] = nil
    }

    private func fail(_ id: RequestID, with error: Error) {
        sentAt[id] = nil
        settle(id)
        waiting.removeValue(forKey: id)?.resume(throwing: error)
    }

    private func finish() {
        finished = true
        for (id, continuation) in waiting {
            continuation.resume(throwing: written.contains(id) ? RequestError.unconfirmed : RequestError.notSent)
        }
        waiting.removeAll()
        sentAt.removeAll()
        written.removeAll()
        writtenAt.removeAll()
        continuation.finish()
        outgoing.finish()
    }

    private func decode<T: Decodable>(_ value: JSON?, as type: T.Type) throws -> T {
        guard let value else { throw RequestError.badReply("missing data for \(T.self)") }
        do {
            return try value.decode(type)
        } catch {
            throw RequestError.badReply("\(T.self): \(error)")
        }
    }
}
