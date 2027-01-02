import Foundation
import Network
import Observation

/// Where the app reaches the daemon.
public enum Endpoint: Sendable, Hashable, Codable {
    /// The daemon's Unix socket (the macOS app on the same Mac).
    case local(socket: String)
    /// The tailnet WebSocket (`ws://<mac>:7357`), for the phone and other devices.
    case remote(url: URL)

    func transport(diagnosticID: String) async throws -> any Transport {
        switch self {
        case .local(let socket): try UnixSocketTransport(path: socket)
        case .remote(let url): try await WebSocketTransport.connect(to: url, diagnosticID: diagnosticID)
        }
    }

    public var label: String {
        switch self {
        case .local: "This Mac"
        case .remote(let url): url.host() ?? url.absoluteString
        }
    }

    /// Whether the device's network decides if it can be reached: a Unix socket on this Mac needs none.
    var needsNetwork: Bool {
        switch self {
        case .local: false
        case .remote: true
        }
    }
}

/// How a store opens its connections: the transport, and when a connection checks that the daemon still answers.
public struct Connector: Sendable {
    public let open: @Sendable (_ diagnosticID: String) async throws -> any Transport
    public let liveness: Liveness

    public init(liveness: Liveness, open: @escaping @Sendable (_ diagnosticID: String) async throws -> any Transport) {
        self.liveness = liveness
        self.open = open
    }

    /// The endpoint's own transport, with the default timings: what the apps use.
    public static func standard(_ endpoint: Endpoint) -> Connector {
        Connector(liveness: Liveness()) { id in try await endpoint.transport(diagnosticID: id) }
    }
}

/// The app's state: one connection to the daemon, the session list, and the sessions being watched. Reconnects with
/// backoff when the connection drops, resuming every watched session from its last `seq`.
@MainActor
@Observable
public final class Store {
    /// The connection to the daemon: set only through `transition` (see `Link`).
    public private(set) var link: Link = .connecting(attempt: 1)
    /// Every session the host keeps, in any state but archived.
    public internal(set) var sessions: [SessionEntry] = []
    /// The drafts of sessions not created yet, newest first.
    public internal(set) var drafts: [Draft] = []
    /// The drafts of sessions' prompt boxes.
    private var sessionDrafts: [SessionKey: Draft] = [:]
    /// Sessions under their Epic or parent Task, as the daemon groups them.
    public internal(set) var sessionGroups: [SessionGroup] = []
    /// The chats: the app's first, then by name, as the daemon lists them.
    public internal(set) var chats: [ChatEntry] = []
    /// Daemon-wide state (keep-awake); nil until the daemon sends it. Setting it updates the key bindings.
    public internal(set) var daemon: DaemonState? {
        didSet {
            guard let daemon else { return }
            keymapBlocks = daemon.keyboardShortcuts
            // A selection the host can't resolve keeps the last good theme.
            if let resolved = daemon.theme.resolved { theme = resolved }
        }
    }
    /// The theme the host resolved for this device: this device's cache until the daemon sends its state; nil before
    /// the first one ever (the app's built-in look).
    public private(set) var theme: ResolvedTheme? = ThemeCache().theme()
    /// The host's `[[keyboard.shortcuts]]` blocks: this device's cache until the daemon sends its state.
    public private(set) var keymapBlocks = KeymapCache().blocks()
    /// The defaults and the host's blocks, for this device.
    public var keymap: Keymap { Keymap(file: keymapBlocks, device: device) }
    /// Models of watched sessions, and of the last few shown before them (`kept`), by key. A kept session's model is what
    /// it was when it stopped being watched: watching it again shows it at once and catches it up.
    public internal(set) var models: [SessionKey: SessionModel] = [:]
    /// The model names loaded lists have given, while the app runs: what a model select shows before its list loads.
    public private(set) var modelNames = ModelNames()
    /// The sessions no longer watched whose models stay, most recent last.
    private var kept = KeptSessions(limit: 5)
    /// The sessions the store has models for, or is getting them for: watched or kept. What's cached for a session (its
    /// images) lives as long as it's here. Changes only on a watch, an unwatch, or a session ending, never with a model:
    /// a view reading it doesn't redraw for every streamed change.
    public var shown: Set<SessionKey> { Set(watchers.keys).union(kept.sessions) }
    /// What watched live sessions' widgets show, by key: the daemon's latest.
    public internal(set) var contexts: [SessionKey: SessionContext] = [:]
    /// The widgets switched in each session, kept while the app runs; a session's switches outlive its watch.
    public var widgetModes = SessionWidgetModes()
    /// Where the user left each conversation reading, while the app runs: it opens there again. A conversation left
    /// following its end has none. Not observed: the conversation reads it as it opens, and writes it as it scrolls. Kept
    /// with the view its item is of, so a spot from before pi started again is never looked for among new ids.
    @ObservationIgnored public var readingSpots: [SessionKey: SavedSpot] = [:]
    /// What's written to a chat that has no session yet to keep a draft under, while the app runs: its prompt box has it again
    /// wherever the chat shows next (in the window, from the floating panel). Not observed: the box reads it as it opens.
    @ObservationIgnored public var chatDrafts: [ChatID: MessageText] = [:]
    /// The questions the user started to answer, by session and question: one that an approval pushed aside, or that's
    /// left for another session, comes back as it was.
    @ObservationIgnored private var openQuestions: [SessionKey: [String: OpenQuestion]] = [:]
    /// Whether the user is looking at a session here: told to the host on every change and connection (`Notifications/`).
    public var presence = Presence() {
        didSet { if presence.session != oldValue.session { tellPresence() } }
    }
    /// A session to show, asked from outside the window (a tapped notification): the window shows it and clears it.
    public var requested: NotificationReply.ShownSession?
    /// Shows a notification the host leaves to this Mac app, or takes one back.
    @ObservationIgnored public var notify: (@MainActor (LocalNotification) -> Void)?
    /// This device's registration for push, repeated on every connection; nil when it takes none.
    @ObservationIgnored private var registration: PushRegistration?
    /// Why a session's watch failed, by key: its conversation shows it instead of waiting for a snapshot. Cleared when
    /// the session is watched again, a model for it comes, or no screen shows it any more.
    public private(set) var watchFailures: [SessionKey: String] = [:]
    /// What the host hasn't confirmed, in the order the user made it: messages, images added to or removed from a box,
    /// and a box's text. Kept on the device (`unsent`), and delivered oldest first whenever the link is connected.
    public private(set) var unsentWork = UnsentWork()
    /// Messages not yet confirmed by the daemon, oldest first. A message leaves the outbox when the daemon accepts it
    /// (and stays pending until its conversation shows it, `landing`); see `send`.
    public var outbox: [Outgoing] { unsentWork.messages }
    /// Messages the daemon took that their conversations don't show yet. Not kept on the device: the daemon has them.
    private var landing = LandingMessages()
    /// Each pending message's text as Markdown, by id: parsed once, not as a view redraws.
    @ObservationIgnored private var pendingMarkdown: [String: MarkdownDocument] = [:]
    /// Prompt boxes' text saves the host hasn't answered, the last one per draft key; see `saveDraft`.
    var unsavedDrafts: [UnsavedDraft] { unsentWork.texts }
    /// Every draft as the host has it: what `drafts` and `sessionDrafts` show.
    @ObservationIgnored private var hostDrafts = HostDrafts()
    /// Writes the unsent work to the device, off the main thread.
    private let writer: UnsentWriter
    /// Loading what an earlier run left: nothing is delivered before it's in.
    private var loading: Task<Void, Never>?

    public let endpoint: Endpoint
    private let client: String
    /// The device this app runs on: the host resolves client settings for it.
    public let device: ClientDevice
    private let connector: Connector
    private var connection: Connection?
    /// A connection opened beside a quiet one when the app came back to the foreground, ready to take over: `run`
    /// adopts it when the quiet one closes.
    private var replacement: (connection: Connection, trace: Diagnostics)?
    /// Highlighted code by content (`highlight`).
    @ObservationIgnored private lazy var highlights = CodeHighlights { [weak self] language, code in
        guard let self else { throw Connection.RequestError.notSent }
        return try await self.read { try await $0.highlight(language: language, code: code) }
    }
    /// What prompt boxes offer after a `/` (`commands`).
    @ObservationIgnored private lazy var commandLists = CommandLists { [weak self] place in
        guard let self else { throw Connection.RequestError.notSent }
        return try await self.read { try await $0.commands(for: place) }
    }
    /// The diffs of the files questions would change, by session and question (`fileReview`).
    @ObservationIgnored private var reviews: [ReviewKey: [FileDiff]] = [:]
    private struct ReviewKey: Hashable {
        let session: SessionKey
        let question: String
    }
    /// How many screens are watching each session. SwiftUI can show a new screen (watch) before it removes the old
    /// one (unwatch) for the same session, so a set would drop the newer screen's watch.
    private var watchers: [SessionKey: Int] = [:]
    private var watched: Dictionary<SessionKey, Int>.Keys { watchers.keys }
    /// The watched sessions no pi runs: read from their files, whatever the session list says of them, until they're live.
    private var stopped: Set<SessionKey> = []
    /// The watched sessions the host answered the watch of: what's asked of their conversations is read where it's watched.
    private var answered: Set<SessionKey> = []
    private var runner: Task<Void, Never>?
    private let diagnostics = Diagnostics()
    private var pathMonitor: NWPathMonitor?
    /// A connection check in flight (`wake`), so overlapping triggers send one ping.
    private var verifying: Task<Void, Never>?
    /// Attempts that failed in a row since the last connection that worked: the next delay grows with it.
    private var failures = 0
    /// The wait `run` is in (before a retry, or for the network), and which one: `wake` ends it early.
    private var sleeper: CheckedContinuation<Void, Never>?
    private var sleepID = 0
    /// Reads waiting for the next connection (`read`), resumed when the link is connected again.
    private var readyWaiters: [UUID: CheckedContinuation<Connection?, Never>] = [:]
    /// How long a read lost with its connection waits for the next one.
    static let readWait: Duration = .seconds(15)

    /// A store that reaches `endpoint` through `connector` (tests pass one over a fake transport), keeping its unsent
    /// work in `unsent`. What an earlier run left there is loaded first and delivered once connected.
    public init(
        endpoint: Endpoint, client: String, device: ClientDevice, connector: Connector, unsent: UnsentStorage
    ) {
        self.endpoint = endpoint
        self.client = client
        self.device = device
        self.connector = connector
        writer = UnsentWriter(unsent, endpoint: endpoint)
        let writer = writer
        let diagnostics = diagnostics
        loading = Task { [weak self] in
            let loaded = await writer.load()
            switch loaded {
            case .none:
                break
            case .work(let work):
                diagnostics.record(
                    "unsent.loaded entries=\(work.entries.count) messages=\(work.messages.count)", detail: .info)
                self?.filedTexts.formUnion(work.texts.map(\.key))
                self?.unsentWork.prepend(work)
            case .setAside:
                diagnostics.record("unsent.set_aside reason=unreadable", detail: .info)
            case .failed(let code):
                diagnostics.record("unsent.load_failed code=\(code)", detail: .info)
            }
            self?.loading = nil
            self?.deliverOutbox()
        }
    }

    /// A store that reaches `endpoint` through its own transport (`Connector.standard`).
    public convenience init(endpoint: Endpoint, client: String, device: ClientDevice, unsent: UnsentStorage) {
        self.init(endpoint: endpoint, client: client, device: device, connector: .standard(endpoint), unsent: unsent)
    }

    /// Writes what's unsent now (the latest wins). Messages and images are written as soon as they're made; text
    /// only while the connection isn't known to be live, or when `withText` (leaving the foreground).
    @discardableResult
    private func persist(withText: Bool = false) -> Task<Void, Never> {
        let work = unsentWork.persisted(withText: withText || !link.isConnected, filed: filedTexts)
        filedTexts = Set(work.texts.map(\.key))
        writes += 1
        let version = writes
        let writer = writer
        return Task { await writer.write(work, version: version) }
    }

    /// The drafts with a text in the file: one that waits behind something else isn't taken out before the host answered it.
    @ObservationIgnored private var filedTexts: Set<String> = []

    /// Writes made so far, numbering each so the writer never lets an older one replace a newer one.
    @ObservationIgnored private var writes: UInt64 = 0

    /// Writes everything the host hasn't confirmed, text included, and returns once it's on disk: for leaving the
    /// foreground (iOS suspends the app soon after) and for quitting.
    public func flushUnsent() async {
        await persist(withText: true).value
    }

    /// Starts connecting (and keeps reconnecting) until `stop`.
    public func start() {
        guard runner == nil else { return }
        diagnostics.record("store.start")
        let monitor = NWPathMonitor()
        let diagnostics = diagnostics
        monitor.pathUpdateHandler = { [weak self] path in
            // Status/interface types only: no IP addresses, Wi-Fi names, or endpoint URLs.
            let interfaces = path.availableInterfaces.filter { path.usesInterfaceType($0.type) }
                .map { String(describing: $0.type) }.joined(separator: ",")
            diagnostics.record(
                "network.path status=\(path.status) interfaces=\(interfaces) expensive=\(path.isExpensive) constrained=\(path.isConstrained)"
            )
            // A network change (Wi-Fi to cellular, a VPN or proxy switching) can leave the connection dead while
            // writes still seem to succeed. The first update is the current path, not a change.
            let signature = "\(path.status) \(interfaces)"
            let satisfied = path.status == .satisfied
            Task { @MainActor in self?.networkChanged(to: signature, satisfied: satisfied) }
        }
        monitor.start(queue: DispatchQueue(label: "piton.network-diagnostics"))
        pathMonitor = monitor
        runner = Task { [weak self] in await self?.run() }
    }

    public func stop() {
        diagnostics.record("store.stop")
        releaseTextWaiters()
        pathMonitor?.cancel()
        pathMonitor = nil
        lastPath = nil
        verifying?.cancel()
        verifying = nil
        runner?.cancel()
        runner = nil
        endSleep()
        for waiter in readyWaiters.values { waiter.resume(returning: nil) }
        readyWaiters.removeAll()
        let connection = connection
        let replacement = replacement?.connection
        self.connection = nil
        self.replacement = nil
        Task {
            await connection?.close()
            await replacement?.close()
        }
    }

    /// Makes sure the connection works, for when it may have died unnoticed: the app returning to the foreground (iOS
    /// suspends it in the background), or a network change. A store waiting to retry retries now, with the shortest
    /// delay again. A connected store probes the daemon; coming back to the foreground, a probe still unanswered after
    /// `Liveness.replaceAfter` opens a replacement beside the connection, and whichever answers first is kept.
    public func wake(_ reason: Wakeup) {
        guard runner != nil else { return }
        failures = 0
        switch link {
        case .offline, .connecting:
            return
        case .retrying:
            diagnostics.record("store.retry_now reason=\(reason.rawValue)", detail: .info)
            endSleep()
        case .connected, .unresponsive:
            check(reason)
        }
    }

    /// Probes the connection; see `wake`.
    private func check(_ reason: Wakeup) {
        guard let connection, verifying == nil else { return }
        let liveness = connector.liveness
        verifying = Task { [weak self] in
            let started = ContinuousClock.now
            let probe = Task { await connection.probe(reason: reason.rawValue) }
            let replacing: Task<Void, Never>? =
                switch reason {
                case .foreground, .user:
                    Task { [weak self] in
                        try? await Task.sleep(for: liveness.replaceAfter)
                        guard !Task.isCancelled else { return }
                        await self?.replace(connection)
                    }
                case .network: nil
                }
            let alive = await probe.value
            if alive { replacing?.cancel() }
            await replacing?.value
            self?.diagnostics.record(
                "store.verified reason=\(reason.rawValue) alive=\(alive) elapsed=\(started.duration(to: .now))",
                detail: .info)
            self?.verifying = nil
        }
    }

    /// Opens a connection beside `quiet`; when it's ready before `quiet` answers its probe (the caller cancels this
    /// task when it does), it takes over and `quiet` is closed.
    private func replace(_ quiet: Connection) async {
        let trace = Diagnostics()
        trace.record("connect.replacement_begin store=\(diagnostics.id)", detail: .info)
        let started = ContinuousClock.now
        do {
            let fresh = try await open(trace: trace)
            guard !Task.isCancelled, connection === quiet, runner != nil else {
                trace.record("connect.replacement_dropped elapsed=\(started.duration(to: .now))", detail: .info)
                await fresh.close()
                return
            }
            trace.record("connect.replacement_ready elapsed=\(started.duration(to: .now))", detail: .info)
            replacement = (fresh, trace)
            await quiet.close()
        } catch {
            trace.record("connect.replacement_failed error=\(Diagnostics.failure(error))", detail: .info)
        }
    }

    /// The last network path seen (status and interfaces), to tell a change from a repeat.
    private var lastPath: String?

    private func networkChanged(to path: String, satisfied: Bool) {
        defer { lastPath = path }
        guard endpoint.needsNetwork else { return }
        switch (satisfied, link) {
        case (false, .offline):
            return
        case (false, .connecting), (false, .connected), (false, .unresponsive), (false, .retrying):
            diagnostics.record("store.offline", detail: .info)
            transition(.pathLost)
            // Whatever was open can't answer now: its requests fail at once instead of waiting for a probe.
            let open = connection
            Task { await open?.close() }
            return
        case (true, .offline):
            diagnostics.record("store.online", detail: .info)
            failures = 0
            transition(.pathRestored)
            endSleep()
            return
        case (true, .connecting), (true, .connected), (true, .unresponsive), (true, .retrying):
            break
        }
        guard let lastPath, lastPath != path else { return }
        wake(.network)
    }

    /// Moves the link on (see `Link.next`). Connected (ready, or answering again after an unresponsive spell), reads
    /// waiting for a connection go, and so do the outbox and the draft saves kept meanwhile.
    private func transition(_ event: Link.Event) {
        let next = link.next(event)
        guard next != link else { return }
        link = next
        switch next {
        case .connected:
            guard let connection else { return }
            let waiters = readyWaiters
            readyWaiters.removeAll()
            for waiter in waiters.values { waiter.resume(returning: connection) }
            // The device first: what the user looks at here isn't taken back here.
            register(over: connection)
            tellPresence()
            deliverOutbox()
        case .offline, .connecting, .unresponsive, .retrying:
            break
        }
    }

    /// Waits until `deadline` (or, without one, until woken), or until `endSleep`.
    private func sleep(until deadline: ContinuousClock.Instant?) async {
        sleepID += 1
        let id = sleepID
        await withCheckedContinuation { continuation in
            sleeper = continuation
            guard let deadline else { return }
            Task { [weak self] in
                try? await Task.sleep(until: deadline)
                guard let self, self.sleepID == id else { return }
                self.endSleep()
            }
        }
    }

    private func endSleep() {
        let waiting = sleeper
        sleeper = nil
        waiting?.resume()
    }

    // MARK: Sessions

    /// Watch and unwatch requests, in the order screens made them. Separate tasks could reach the daemon in any
    /// order: "watch" before an earlier "unwatch" leaves a screen waiting for a snapshot that never comes.
    private var subscriptions: Task<Void, Never>?

    private func enqueue(
        _ label: String, _ request: @escaping @MainActor (Connection) async throws -> Void,
        failed: @escaping @MainActor (any Error) -> Void
    ) {
        let previous = subscriptions
        let queued = ContinuousClock.now
        let diagnostics = diagnostics
        diagnostics.record("subscription.queued \(label) behind_previous=\(previous != nil)")
        subscriptions = Task { [weak self] in
            await previous?.value
            // No connection: `run` re-watches every watched session when it reconnects.
            guard let self, let connection = self.connection else {
                diagnostics.record("subscription.deferred \(label) reason=no_connection")
                return
            }
            diagnostics.record("subscription.started \(label) waited=\(queued.duration(to: .now))")
            let outcome: String
            do {
                try await request(connection)
                outcome = "ok"
            } catch let error as Connection.RequestError where error.isLost {
                // Redone by the reconnect (`prepare`): not an error to show.
                outcome = "lost"
            } catch {
                failed(error)
                outcome = "failed \(Diagnostics.failure(error))"
            }
            diagnostics.record(
                "subscription.finished \(label) outcome=\(outcome) elapsed=\(queued.duration(to: .now))")
        }
    }

    /// What a screen shows of a session: a live one's view as it changes, or a stopped one's conversation, read from its
    /// file (one the session list doesn't have too: archived, or a pi file no session has).
    public enum WatchKind: Sendable, Hashable {
        case live, stopped
    }

    /// A screen starts showing `session`. Balanced by `unwatch` when it goes away. A kept session shows its model at once
    /// and is caught up from it.
    public func watch(_ session: SessionKey, as kind: WatchKind = .live) {
        let count = watchers[session, default: 0]
        watchers[session] = count + 1
        switch kind {
        case .live: stopped.remove(session)
        case .stopped: stopped.insert(session)
        }
        let wasKept = kept.take(session)
        diagnostics.record(
            "watch.requested session=\(session) watchers=\(count + 1) kept=\(wasKept) connected=\(connection != nil)")
        // Already watched by another screen: it shares the model.
        guard count == 0 else { return }
        watchFailures[session] = nil
        enqueue("watch session=\(session)") { [weak self] connection in
            // The model as it is when the request goes: a screen may have come and gone since.
            if let model = self?.models[session], model.resumePoint != nil {
                try await connection.resume(model)
            } else {
                try await connection.watch(session)
            }
            if self?.watchers[session] != nil { self?.answered.insert(session) }
        } failed: { [weak self] error in
            // A screen still shows it: its conversation says why it doesn't come.
            guard let self, self.watchers[session] != nil else { return }
            self.watchFailures[session] = String(describing: error)
        }
    }

    // MARK: The user's work

    /// The boards and pages the screens show.
    private var work = HostWork()

    /// A project's board while a screen shows it; nil until it's here.
    public func board(_ project: ProjectID) -> Board? { work.boards[project] }

    /// An item's page while a screen shows it; nil until it's here.
    public func page(_ item: WorkItemID) -> ItemPage? { work.pages[item] }

    /// Why a board or a page that a screen shows doesn't come.
    public private(set) var workFailures: [WorkSubject: String] = [:]

    /// A screen starts showing a board or a page. Balanced by `unwatch`.
    public func watch(_ subject: WorkSubject) {
        guard work.watch(subject) else { return }
        ask(for: subject)
    }

    public func unwatch(_ subject: WorkSubject) {
        guard work.unwatch(subject) else { return }
        workFailures[subject] = nil
        passMarks()
        enqueue("unwatch work") {
            try await $0.unwatch(subject)
        } failed: { _ in
        }
    }

    /// Asks the host for all of it, and for what changes from then on.
    private func ask(for subject: WorkSubject) {
        workFailures[subject] = nil
        enqueue("watch work") { [weak self] connection in
            // No screen shows it any more: its `unwatch` comes next.
            guard self?.work.shows(subject) == true else { return }
            try await connection.watch(subject)
        } failed: { [weak self] error in
            guard let self, self.work.shows(subject) else { return }
            self.work.refused(subject)
            self.workFailures[subject] = String(describing: error)
            self.passMarks()
        }
    }

    /// Changes something of the user's work. It's kept on the device until the host answers, and applied once however often
    /// it's sent. Its ID; nil when the app was never connected, so there's nothing to change yet.
    @discardableResult
    public func change(_ change: WorkChange) -> UnsentChange.ID? {
        guard let host = daemon?.hostID else { return nil }
        let unsent = UnsentChange(id: UUID().uuidString, host: host, change: change)
        unsentWork.add(unsent)
        diagnostics.record("unsent.change change=\(unsent.id)", detail: .info)
        // On the device before it goes, as a message is.
        let written = persist()
        Task { [weak self] in
            await written.value
            self?.deliverOutbox()
        }
        return unsent.id
    }

    /// The changes the host hasn't confirmed, oldest first: on their way, or refused and waiting for the user. Once one is
    /// gone, the boards and pages shown have it.
    public var unsentChanges: [UnsentChange] { unsentWork.changes }

    /// Sends a refused change again, as `change` when the user made another one of it.
    public func retryChange(_ id: UnsentChange.ID, as change: WorkChange? = nil) {
        unsentWork.retry(change: id, as: change)
        persist()
        deliverOutbox()
    }

    /// Gives a refused change up.
    public func dropChange(_ id: UnsentChange.ID) {
        unsentWork.drop(change: id)
        persist()
    }

    public func searchItems(_ query: String, in project: ProjectID? = nil) async throws -> [FoundWork] {
        try await read { try await $0.searchItems(query, in: project) }
    }

    public func revisions(of document: DocumentID) async throws -> [DocumentRevision] {
        try await read { try await $0.revisions(of: document) }
    }

    public func text(of document: DocumentID, revision: Int) async throws -> String {
        try await read { try await $0.text(of: document, revision: revision) }
    }

    /// What's in a file of an item's work folder (`PageFile.content`).
    public func itemFile(_ content: String) async throws -> Data {
        try await read { try await $0.itemFile(content) }
    }

    /// The scratch files of an attempt whose item is finished, for the user to remove; nil without any. Throws why they stay, such as
    /// a session that still runs for the item. The host looks through the whole folder for it.
    public func scratch(of attempt: AttemptID) async throws -> RemovableScratch? {
        try await read { try await $0.scratch(of: attempt) }
    }

    /// Removes what the user `seen` and confirmed. Nothing is removed when it's different by now: ask for it again then. It
    /// never waits on the device for a host that's away, as a change does.
    public func removeScratch(of attempt: AttemptID, seen: RemovableScratch) async throws {
        try await read { try await $0.removeScratch(of: attempt, seen: seen) }
    }

    /// How far this connection's events were applied, by its marks (`Connection.changeWork`).
    @ObservationIgnored private var marks = Marks()

    private struct Marks {
        /// The newest one that came, and the newest one everything shown is up to.
        var came: UInt64 = 0
        var passed: UInt64 = 0
        var waiting: [(mark: UInt64, continuation: CheckedContinuation<Void, any Error>)] = []
    }

    /// Waits until everything before `mark` shows. Throws when the connection ended before: the change may not show yet, so it
    /// goes again on the next one, which the host answers without applying it twice.
    private func shown(upTo mark: UInt64, over connection: Connection) async throws {
        guard self.connection === connection else { throw Connection.RequestError.unconfirmed }
        guard marks.passed < mark else { return }
        try await withCheckedThrowingContinuation { marks.waiting.append((mark, $0)) }
    }

    /// The marks that came count once no board or page is about to be replaced as a whole: until then, what's shown may miss
    /// the change.
    private func passMarks() {
        guard !work.awaited else { return }
        marks.passed = marks.came
        let passed = marks.passed
        let done = marks.waiting.filter { $0.mark <= passed }
        marks.waiting.removeAll { $0.mark <= passed }
        for waiter in done { waiter.continuation.resume() }
    }

    /// A connection ended, or a new one begins, whose marks count from 1.
    private func releaseMarks() {
        let waiting = marks.waiting
        marks = Marks()
        for waiter in waiting { waiter.continuation.resume(throwing: Connection.RequestError.unconfirmed) }
    }

    /// Waits until a screen's watch of `session` was answered and its conversation is here; throws why it won't be.
    public func shown(_ session: SessionKey) async throws {
        while !(answered.contains(session) && models[session]?.resumePoint != nil) {
            if let failure = watchFailures[session] { throw Connection.RequestError.refused(failure) }
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    /// A screen stops showing `session`; the daemon stops sending it when no screen shows it. Its model is kept, as one
    /// of the last few sessions shown.
    public func unwatch(_ session: SessionKey) {
        guard let count = watchers[session] else { return }
        guard count <= 1 else {
            watchers[session] = count - 1
            return
        }
        watchers[session] = nil
        answered.remove(session)
        contexts[session] = nil
        watchFailures[session] = nil
        // A stopped one's isn't kept: the next session list would say it isn't live.
        if stopped.remove(session) == nil, models[session]?.resumePoint != nil {
            if let dropped = kept.keep(session) { models[dropped] = nil }
        } else {
            models[session] = nil
        }
        // No screen shows it: a failure is only logged (`enqueue`).
        enqueue("unwatch session=\(session)") {
            try await $0.unwatch(session)
        } failed: { _ in
        }
    }

    /// Forgets a session that ended or that the daemon refused, whoever was watching it.
    private func forget(_ session: SessionKey) {
        watchers[session] = nil
        answered.remove(session)
        stopped.remove(session)
        models[session] = nil
        _ = kept.take(session)
        contexts[session] = nil
        watchFailures[session] = nil
        readingSpots[session] = nil
        openQuestions[session] = nil
        for message in outbox where message.session == session && message.state == .sending {
            unsentWork.update(message: message.id) { $0.state = .failed("the session ended") }
        }
        landing.forget(session)
        persist()
    }

    /// A message the user sent that the daemon hasn't confirmed.
    public struct Outgoing: Sendable, Identifiable, Equatable, Codable {
        public enum State: Sendable, Equatable, Codable {
            /// On its way, or waiting for the connection to come back; it's re-sent then.
            case sending
            /// The daemon or pi refused it. `retry` sends it again; `withdraw` takes it back.
            case failed(String)
        }

        /// How a message reaches its session: straight to it, or through its chat (`chat.send`, which may start the
        /// chat's next session first, after an idle gap).
        public enum Route: Sendable, Equatable, Codable {
            case session
            case chat(ChatID)
        }

        /// Also the message's id on the wire: the daemon passes a message to pi once, however often it's sent.
        public let id: String
        /// The session it's shown in: a chat's current one.
        public let session: SessionKey
        public let route: Route
        public let text: MessageText
        public let mode: SendMode
        /// The prompt box's draft: its images go with the message (the host reads them when it sends).
        public let draft: String?
        /// The ids of the images that go with it, from the box's draft: what Delete removes.
        public let images: [String]
        /// Unix milliseconds of when the user sent it: the time its pending card shows.
        public let at: Int64
        /// Where it shows until its conversation does (`PendingMessage`).
        public let place: Place
        public internal(set) var state: State
        /// Whether a send of it may have been written to a connection: set and kept on the device before the write. A
        /// written message whose reply was lost may have reached pi, so it can't be taken back (`withdraw`).
        public internal(set) var written: Bool

        public init(
            id: String, session: SessionKey, route: Route = .session, text: MessageText, mode: SendMode, draft: String?,
            images: [String], at: Int64 = 0, place: Place = .conversation, state: State = .sending,
            written: Bool = false
        ) {
            self.id = id
            self.session = session
            self.route = route
            self.text = text
            self.mode = mode
            self.draft = draft
            self.images = images
            self.at = at
            self.place = place
            self.state = state
            self.written = written
        }

        /// Where a sent message shows until its conversation does: decided when it's sent, and kept, so it doesn't move
        /// as the agent's status changes on its way (a run starts before its user message comes).
        public enum Place: Sendable, Equatable, Codable {
            /// The conversation's next message: the agent was idle.
            case conversation
            /// The queue's next message: the agent was working.
            case queue
        }

        /// Whether the user can take it back (`Store.withdraw`): the host can't have it, because no send of it was ever
        /// written, or the host refused it.
        public var withdrawable: Bool {
            switch state {
            case .failed: true
            case .sending: !written
            }
        }
    }

    /// What taking an unsent message back is for.
    public enum Withdrawal: Sendable, Equatable {
        /// It goes back into its box: its images stay in the draft.
        case edit
        /// It's dropped, with its images.
        case delete
    }

    /// The outbox's messages for `session`.
    public func outbox(for session: SessionKey) -> [Outgoing] {
        outbox.filter { $0.session == session }
    }

    /// The messages sent to `session` that its conversation doesn't show yet, oldest first: what the daemon took and its
    /// view is still bringing, then the outbox's. One the conversation shows already goes, whatever stage it's at: the
    /// view's changes can reach the app before the daemon's reply to the send, and the item and its pending card would
    /// both show until the reply came.
    public func pending(for session: SessionKey) -> [PendingMessage] {
        let landing = landing.messages(for: session).map { ($0, PendingMessage.Stage.landing) }
        let unsent = outbox(for: session).map { ($0, PendingMessage.Stage.unsent) }
        let model = models[session]
        return (landing + unsent)
            .filter { message, _ in !(model?.shows(sent: message.id) ?? false) }
            .map { message, stage in
                PendingMessage(message: message, stage: stage, markdown: markdown(of: message))
            }
    }

    private func markdown(of message: Outgoing) -> MarkdownDocument? {
        guard !message.text.isEmpty else { return nil }
        if let kept = pendingMarkdown[message.id] { return kept }
        let document = MarkdownDocument(message.text)
        pendingMarkdown[message.id] = document
        // Only what's pending stays: the rest went with its message.
        let pending = Set(outbox.map(\.id)).union(landing.bySession.values.flatMap { $0.map(\.message.id) })
        pendingMarkdown = pendingMarkdown.filter { pending.contains($0.key) }
        return document
    }

    // MARK: Notifications

    /// A device's registration, and what hears the host's answer to it.
    public struct PushRegistration {
        public let device: String
        public let address: PushAddress
        public let registered: @MainActor (_ answer: Registered) -> Void

        public init(
            device: String, address: PushAddress, registered: @escaping @MainActor (_ answer: Registered) -> Void
        ) {
            self.device = device
            self.address = address
            self.registered = registered
        }
    }

    /// The sessions, chats' included, with something the user hasn't seen; nil until the host's list is here.
    public var unreadSessions: Set<SessionKey>? {
        guard link.isConnected else { return nil }
        return Set((sessions + chats.compactMap(\.session)).filter(\.unread).map(\.key))
    }

    /// Takes push notifications on this device from now on, on every connection.
    public func takeNotifications(_ registration: PushRegistration) {
        self.registration = registration
        if link.isConnected, let connection { register(over: connection) }
    }

    /// Takes no more notifications on this device. Best effort: without a connection, Apple tells the host once the app
    /// is gone.
    public func dropNotifications(device: String) async {
        registration = nil
        try? await connection?.unregister(device: device)
    }

    private func register(over connection: Connection) {
        guard let registration else { return }
        Task { [diagnostics] in
            do {
                registration.registered(
                    try await connection.register(device: registration.device, registration.address))
            } catch {
                diagnostics.record("notifications.register_failed error=\(Diagnostics.failure(error))", detail: .info)
            }
        }
    }

    /// Tells the host which session the user is looking at, in the order it changed. A connection that drops loses it
    /// on the host too, and the next one is told again.
    private func tellPresence() {
        guard link.isConnected, let connection else { return }
        let user = presence.user
        let previous = tellingPresence
        tellingPresence = Task {
            await previous?.value
            try? await connection.present(user)
        }
    }

    @ObservationIgnored private var tellingPresence: Task<Void, Never>?

    /// Returns once the host has the last presence, or the connection lost it: iOS suspends the app soon after it
    /// leaves the screen.
    public func flushPresence() async {
        await tellingPresence?.value
    }

    /// As `flushPresence()`, for at most `limit`: a dead connection doesn't hold up a quit.
    public func flushPresence(within limit: Duration) async {
        let telling = tellingPresence
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            var waiting: CheckedContinuation<Void, Never>? = done
            let finish: @MainActor () -> Void = {
                waiting?.resume()
                waiting = nil
            }
            Task {
                await telling?.value
                finish()
            }
            Task {
                try? await Task.sleep(for: limit)
                finish()
            }
        }
    }

    /// What a message came to.
    public enum Sent: Sendable, Equatable {
        case delivered
        case refused(String)
        /// Not confirmed in time: it stays in the outbox and goes when it can.
        case waiting
    }

    /// Sends a reply from a notification, and waits up to `limit` for the host to take it. The app may have been started
    /// for it, with no session list yet, so the notification says where it goes.
    public func reply(
        to session: NotificationReply.ShownSession, text: String, within limit: Duration
    ) async -> Sent {
        let route: Outgoing.Route =
            switch session {
            case .session: .session
            case .chat(let chat, _): .chat(chat)
            }
        let id = send(session.key, text: MessageText(text), mode: .followUp, route: route)
        let deadline = ContinuousClock.now + limit
        while ContinuousClock.now < deadline {
            guard let message = outbox.first(where: { $0.id == id }) else { return .delivered }
            switch message.state {
            case .failed(let reason): return .refused(reason)
            case .sending: try? await Task.sleep(for: .milliseconds(100))
            }
        }
        return .waiting
    }

    /// Says yes to a question from its notification, once connected within `limit`. Never kept for later: the question may
    /// be gone by then.
    public func approve(
        _ session: NotificationReply.ShownSession, question: String, within limit: Duration
    ) async -> Sent {
        let deadline = ContinuousClock.now + limit
        while ContinuousClock.now < deadline {
            guard link.isConnected, let connection else {
                try? await Task.sleep(for: .milliseconds(100))
                continue
            }
            do {
                try await connection.approve(session.key, question: question)
                return .delivered
            } catch Connection.RequestError.refused(let reason) {
                return .refused(reason)
            } catch {
                // Lost: sent again, the host refuses a second answer.
                try? await Task.sleep(for: .milliseconds(100))
            }
        }
        return .waiting
    }

    // MARK: Sending

    /// Sends a message. It waits in the outbox until the daemon confirms it. When the connection drops before the
    /// reply, the message may or may not have reached pi: it's sent again with the same id after reconnecting, and the
    /// daemon passes it on only if it hadn't.
    ///
    /// Sending ends the session's draft, on the host and here: a save of the box's text the host hasn't confirmed yet is
    /// dropped, so it can't bring the sent text back as the draft after a reconnect.
    /// `route` is worked out from the session list unless given.
    @discardableResult
    public func send(
        _ session: SessionKey, text: MessageText, mode: SendMode = .prompt, draft: String? = nil, images: [String] = [],
        at: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000), route: Outgoing.Route? = nil
    ) -> Outgoing.ID {
        let message = Outgoing(
            id: UUID().uuidString, session: session, route: route ?? self.route(of: session), text: text, mode: mode,
            draft: draft,
            images: images, at: Int64(clamping: at), place: place(of: session))
        unsentWork.send(message, at: at)
        diagnostics.record(
            "outbox.queued message=\(message.id) session=\(session) mode=\(mode.rawValue)", detail: .info)
        // On the device before it goes: a kill or a crash from here on can't lose it.
        let written = persist()
        Task { [weak self] in
            await written.value
            self?.deliverOutbox()
        }
        return message.id
    }

    /// Where a message sent to `session` now lands: the queue while the agent works, or while an earlier message is on
    /// its way into the conversation (it starts a run, so pi queues this one); else the conversation.
    private func place(of session: SessionKey) -> Outgoing.Place {
        let ahead = pending(for: session).contains { $0.message.place == .conversation }
        return isWorking(session) || ahead ? .queue : .conversation
    }

    /// Whether `session`'s agent is working, as its view's state says (else its list entry): a message sent now waits
    /// in the queue.
    public func isWorking(_ session: SessionKey) -> Bool {
        switch models[session]?.state?.status ?? entry(session)?.live?.status ?? .idle {
        case .working, .needsInput: true
        case .idle, .stopping: false
        }
    }

    /// Sends a failed message again.
    public func retry(_ message: Outgoing.ID) {
        unsentWork.update(message: message) { $0.state = .sending }
        persist()
        deliverOutbox()
    }

    /// Takes an unsent message back, for `purpose`: the message, or nil when it may have reached pi already (a send of
    /// it was written and its reply lost) or is gone. It's sent again then, and the daemon passes it on once. Deleting
    /// removes its images from its draft too, in order (the last one removes a draft without text). The draft's text is
    /// its box's to save: text typed since the send is newer than the message's.
    public func withdraw(_ message: Outgoing.ID, for purpose: Withdrawal) -> Outgoing? {
        guard let withdrawn = unsentWork.withdraw(message: message) else { return nil }
        diagnostics.record("outbox.withdrawn message=\(message) purpose=\(purpose)", detail: .info)
        switch purpose {
        case .edit:
            break
        case .delete:
            if let draft = withdrawn.draft {
                for image in withdrawn.images { detach(image: image, from: draft) { _ in } }
            }
        }
        persist()
        return withdrawn
    }

    /// The task sending the outbox, if one is running.
    private var delivering: Task<Void, Never>?

    /// Delivers the unsent work one entry at a time, oldest first, each after the previous one's reply: the host gets a
    /// box's images before the message that sends them, and a message before the text typed after it. Stops when the
    /// connection drops; it starts again whenever the link is connected (`transition`). Nothing goes before what an
    /// earlier run left is loaded.
    private func deliverOutbox() {
        guard delivering == nil, loading == nil else { return }
        delivering = Task { [weak self] in
            while let self, let connection = self.connection, self.link.isConnected,
                let entry = self.unsentWork.next(on: self.connectedHost)
            {
                let delivered = await self.deliver(entry, over: connection)
                // A connection that dropped meanwhile may already have been replaced: carry on over the new one.
                if !delivered && self.connection === connection { break }
            }
            self?.delivering = nil
        }
    }

    /// What a delivered entry came to.
    private enum Delivery {
        /// The host took it.
        case taken
        /// The host refused it, saying why.
        case refused(String)
        /// There's nothing of it left to send: it's over, like a refusal nothing can change.
        case undeliverable(String)
        /// The connection lost it: it goes again on the next one.
        case lost(Connection.RequestError)
    }

    /// Text saves waiting their turn in the queue (`saveDraft`), by draft key: told the host's answer.
    @ObservationIgnored private var textWaiters:
        [String: (at: UInt64, continuation: CheckedContinuation<Draft?, Error>)] = [:]

    /// Tells the save waiting for `draft` (the same one, not an older or newer save of its key) how it went.
    private func answerText(_ draft: UnsavedDraft, _ result: Result<Draft?, Error>) {
        guard let waiter = textWaiters[draft.key], waiter.at == draft.at else { return }
        textWaiters[draft.key] = nil
        waiter.continuation.resume(with: result)
    }

    /// The connection ended: saves still waiting their turn won't get it on this one. They stay queued, and the box
    /// hears they were lost.
    private func releaseTextWaiters() {
        let waiting = textWaiters
        textWaiters.removeAll()
        if !waiting.isEmpty { persist(withText: true) }
        for waiter in waiting.values { waiter.continuation.resume(throwing: Connection.RequestError.notSent) }
    }

    /// Sends one entry; false when the connection dropped before the reply.
    private func deliver(_ entry: UnsentEntry, over connection: Connection) async -> Bool {
        let outcome: Delivery
        var kept: Draft?
        do {
            switch try await send(entry, over: connection) {
            case .draft(let draft): kept = draft
            case .message(let session, let point?):
                // Taken: it stays where it shows until its session's view shows it (`LandingMessages`).
                if case .message(let message) = entry {
                    landing.took(message, session: session, at: point)
                    if let model = models[session] { _ = landing.settle(with: model) }
                }
            case .message(_, nil), .done: break
            }
            outcome = .taken
        } catch let error as Connection.RequestError where error.isLost {
            outcome = .lost(error)
        } catch let refusal as WorkRefusal {
            if case .change(let change) = entry { unsentWork.refused(change: change.id, refusal) }
            outcome = .refused(refusal.message)
        } catch let missing as MissingImage {
            outcome = .undeliverable(missing.description)
        } catch {
            outcome = .refused(String(describing: error))
            if case .text(let draft) = entry { answerText(draft, .failure(error)) }
        }
        if case .text(let draft) = entry {
            switch outcome {
            case .taken: answerText(draft, .success(kept))
            case .lost(let error): answerText(draft, .failure(error))
            case .refused, .undeliverable: break
            }
        }
        switch outcome {
        case .taken:
            unsentWork.answered(entry)
        case .undeliverable(let reason):
            unsentWork.answered(entry)
            if case .attach(let image) = entry { tell(image.id, .refused(DraftRefusal(message: reason))) }
        case .refused(let reason):
            switch entry {
            case .message(let message):
                // It waits, failed, for Retry or Delete.
                unsentWork.update(message: message.id) { $0.state = .failed(reason) }
            case .attach(let image):
                if unsentWork.refused(entry) { break }
                images[image.id] = nil
                tell(image.id, .refused(DraftRefusal(message: reason)))
            case .detach(_, let image):
                unsentWork.answered(entry)
                tell("detach:\(image)", .refused(DraftRefusal(message: reason)))
            case .text:
                // The box's next save shows why.
                unsentWork.refused(entry)
            case .change(let change):
                // It waits for the user. One the host couldn't even read says so itself.
                let kept = unsentWork.changes.first { $0.id == change.id }
                if kept?.state == .sending {
                    unsentWork.refused(change: change.id, WorkRefusal(message: reason))
                }
            }
        case .lost(.notSent):
            // Never written: the host can't have it, and it can still be taken back unless an earlier send went out.
            if case .message(let message) = entry, !message.written {
                unsentWork.update(message: message.id) { $0.written = false }
            }
        case .lost:
            break
        }
        record(entry, outcome)
        // Lost: whatever text is unanswered goes to the device too, while the link still reads connected.
        switch outcome {
        case .taken, .refused, .undeliverable: persist()
        case .lost: persist(withText: true)
        }
        switch outcome {
        case .taken, .refused, .undeliverable: return true
        case .lost: return false
        }
    }

    /// An image whose data isn't on the device any more.
    private struct MissingImage: Error, CustomStringConvertible {
        var description: String { "the image's data wasn't kept" }
    }

    /// What the host answered an unsent entry.
    private enum Answered {
        /// A text save: the draft as the host keeps it.
        case draft(Draft?)
        /// A message: the session it went to (a chat's may be newer), and the view's point that shows it; none when
        /// it created the chat's session, or was saved as an edit of a queued message.
        case message(SessionKey, ResumePoint?)
        case done
    }

    /// Sends one entry over `connection`.
    private func send(_ entry: UnsentEntry, over connection: Connection) async throws -> Answered {
        switch entry {
        case .message(let message):
            // Recorded as maybe with pi before it goes, so a kill or a lost reply can't let the user take it back.
            if !message.written {
                unsentWork.update(message: message.id) { $0.written = true }
                await persist().value
            }
            switch message.route {
            case .session:
                let sent = try await connection.sendMessage(
                    message.session, text: message.text, mode: message.mode, id: message.id, draft: message.draft)
                switch sent {
                case .delivered(let point): return .message(message.session, point)
                case .edited: return .message(message.session, nil)
                }
            case .chat(let chat):
                let sent = try await connection.sendToChat(
                    chat, messageID: message.id, text: message.text, mode: message.mode, draft: message.draft)
                switch sent {
                case .session(let session, let point): return .message(session, point)
                // Nobody has it: it waits, failed, for Retry.
                case .trustNeeded(let needed): throw Connection.RequestError.refused(needed.refusal)
                }
            }
        case .text(let draft):
            return .draft(
                try await connection.saveDraft(key: draft.key, target: draft.target, text: draft.text, at: draft.at))
        case .attach(let image):
            guard let data = await writer.image(image.id) ?? images[image.id] else {
                // Its data is gone (a failed write, then a relaunch): nothing to send.
                throw MissingImage()
            }
            // Recorded as maybe on the host before it goes, so a removal after a kill tells the host.
            unsentWork.markSent(image: image.id, of: image.draft)
            await persist().value
            let draft = try await connection.attachImage(
                key: image.draft, image: image.id, target: image.target, mimeType: image.mimeType, data: data,
                at: image.at)
            images[image.id] = nil
            tell(image.id, .attached(draft.images))
            return .done
        case .detach(let draft, let image):
            let kept = try await connection.detachImage(key: draft, image: image)
            tell("detach:\(image)", .removed(kept?.images))
            return .done
        case .change(let change):
            let mark = try await connection.changeWork(change.change, key: change.id)
            try await shown(upTo: mark, over: connection)
            return .done
        }
    }

    private func record(_ entry: UnsentEntry, _ outcome: Delivery) {
        let what: String =
            switch entry {
            case .message(let message): "message=\(message.id)"
            case .attach(let image): "attach image=\(image.id)"
            case .detach(_, let image): "detach image=\(image)"
            case .text(let draft): "text at=\(draft.at)"
            case .change(let change): "change=\(change.id)"
            }
        switch outcome {
        case .taken: diagnostics.record("unsent.taken \(what)", detail: .info)
        case .refused: diagnostics.record("unsent.refused \(what)", detail: .info)
        case .undeliverable: diagnostics.record("unsent.undeliverable \(what)", detail: .info)
        case .lost(let error):
            diagnostics.record("unsent.lost \(what) error=\(Diagnostics.failure(error))", detail: .info)
        }
    }

    public func abort(_ session: SessionKey) async throws {
        try await require().abort(session)
    }

    /// Saves the queued message open in `session`'s prompt box as edited (`text`; the box's images, under `draft`, go
    /// with it): it keeps its place and lane. The box's content as it is after (what it had before the edit); throws when
    /// the request failed. Not through the outbox: the edit is this box's, now.
    public func saveEdit(_ session: SessionKey, text: MessageText, draft: String) async throws -> SentMessage {
        try await require().sendMessage(session, text: text, draft: draft)
    }

    /// Changes a queued message; throws when the request failed. A refusal (the message was sent or removed meanwhile)
    /// is an outcome to show.
    public func changeQueue(_ session: SessionKey, _ change: QueueChange) async throws -> QueueOutcome {
        try await require().changeQueue(session, change)
    }

    /// Answers a question; what the user had filled in goes with it.
    public func answer(_ session: SessionKey, question: String, with answer: QuestionAnswer) async throws {
        try await require().answer(session, question: question, with: answer)
        openQuestions[session]?[question] = nil
    }

    /// `question` as far as the user got with it.
    public func openQuestion(_ session: SessionKey, _ question: Question) -> OpenQuestion {
        guard var open = openQuestions[session]?[question.id] else { return OpenQuestion(question) }
        open.refresh(question)
        return open
    }

    /// Keeps how far the user got with the question `session` shows. The others are kept only while questions wait
    /// behind it.
    public func keep(_ session: SessionKey, _ open: OpenQuestion) {
        if open.question.waiting == 0 { openQuestions[session] = [:] }
        openQuestions[session, default: [:]][open.question.id] = open
    }

    /// The host setting's key: whether the Mac is held awake while sessions are live.
    public static let keepAwakeKey = "daemon.keep_awake"

    /// Turns keep-awake on or off: `daemon.keep_awake` in the host's `config.host.toml`, in whichever file of the pair sets it.
    public func setKeepAwake(_ on: Bool) async -> Bool {
        await setSetting(.host, Self.keepAwakeKey, to: .bool(on), target: .file(local: nil))
    }

    /// Changes `setting` where its value comes from now (`Setting.changeTarget`), whatever its scope; whether the host
    /// took it.
    @discardableResult
    public func changeSetting(_ setting: Setting, to value: JSON) async -> Bool {
        await setSetting(setting.scope, setting.key, to: value, target: setting.changeTarget)
    }

    /// Sets a client setting where this device takes it from: the device section in effect here for `key`, or every
    /// device (`default`) when no section applies yet: `changeSetting` for a key that may not be in the list (a theme
    /// customization).
    @discardableResult
    public func setClientSetting(_ key: String, to value: JSON) async -> Bool {
        await setSetting(.client, key, to: value, target: .section(sectionInEffect(for: key)))
    }

    /// The device section `key`'s value comes from on this device, or `default` when none does.
    public func sectionInEffect(for key: String) -> DeviceSection {
        switch daemon?.setting(.client, key)?.location {
        case .devices(_, let section): section ?? .default
        case .file, .entries, nil: .default
        }
    }

    /// Changes one of the host's settings at `target` (see `Request.settingsSet`).
    public func setSetting(
        _ scope: SettingScope, _ key: String, to value: JSON, target: SettingTarget
    ) async -> Bool {
        do {
            let state = try await require().setSetting(scope, key, to: value, target: target)
            daemon = state
            ClientPreferences().cache(state)
            settingsProblem = nil
            return true
        } catch {
            settingsProblem = SettingsProblem(key: key, message: String(describing: error))
            return false
        }
    }

    /// Changes one entry of a per-entry setting in its file (see `Request.settingsEntry`).
    @discardableResult
    public func changeSettingEntry(
        _ scope: SettingScope, _ key: String, entry: String, file: SettingPlacement, change: SettingEntryChange
    ) async -> Bool {
        do {
            let state = try await require().changeSettingEntry(scope, key, entry: entry, file: file, change: change)
            daemon = state
            ClientPreferences().cache(state)
            settingsProblem = nil
            return true
        } catch {
            settingsProblem = SettingsProblem(key: key, message: String(describing: error))
            return false
        }
    }

    /// The last change to a setting the host refused, and why, for Settings to show until the next change succeeds or
    /// the user dismisses it.
    public var settingsProblem: SettingsProblem?

    /// Changes bindings in the client file's keymap blocks in one write (see `Request.keyboardEdit`).
    public func editKeyboard(_ edits: [KeymapBlockEdit]) async throws {
        guard !edits.isEmpty else { return }
        let state = try await require().editKeyboard(edits)
        daemon = state
        ClientPreferences().cache(state)
    }

    /// Switches host logging until the policy expires or the daemon restarts.
    public func setHostLogging(_ policy: LoggingPolicy) async throws {
        daemon = try await require().setLogging(policy)
    }

    public func stopSession(_ session: SessionKey) async throws {
        try await require().stop(session)
    }

    /// Restarts a live session on its conversation, once it's live again. Without `interrupt`, one that would lose
    /// something isn't touched, and the reply says what.
    public func restartSession(_ session: SessionKey, interrupt: Bool) async throws -> RestartReply {
        try await require().restart(session, interrupt: interrupt)
    }

    /// Has pi summarize a session's conversation now; how it goes shows in the conversation.
    public func compactSession(_ session: SessionKey) async throws {
        try await require().compact(session)
    }

    /// The secrets the live sessions' fnox proxies use. Throws when the request failed.
    public func credentials() async throws -> CredentialListing {
        try await read { try await $0.credentials() }
    }

    /// Clears `secrets` from fnox's daemon and restarts the sessions that use them. Throws when the daemon refused.
    public func refreshCredentials(_ secrets: CredentialSecrets, wait: Bool) async throws -> CredentialReply {
        try await require().refreshCredentials(secrets, wait: wait)
    }

    /// Cancels the refresh that waits; throws when it failed.
    public func cancelCredentialRefresh() async throws {
        try await require().cancelCredentialRefresh()
    }

    /// A project chosen for a new session: the repository's trust question, or what the flow does next; throws when the
    /// request failed.
    public func openProject(_ project: String) async throws -> ProjectOpen {
        let open = try await require().openProject(project)
        if case .ready(let opened) = open {
            promptProjects[.known(opened.project.id, host: opened.host)] = opened.project
        }
        return open
    }

    /// The projects opened for a new session, and those of its drafts: a new prompt's may have nothing in the session list yet,
    /// and an emptied one's nothing any more.
    private var promptProjects: [DraftProject: ProjectRef] = [:]

    /// The project a new session names: one of the session list's, or one opened for the prompt. None for one the host
    /// has still to find by its folder.
    public func project(_ named: DraftProject) -> ProjectRef? {
        guard case .known(let id, let host) = named else { return nil }
        let listed = sessions.compactMap(\.project) + chats.compactMap(\.subject.project) + drafts.compactMap(\.project)
        // The list is the connected host's.
        let its = daemon.map { $0.hostID == host } ?? true
        return (its ? listed.first { $0.id == id } : nil) ?? promptProjects[named]
    }

    /// Its name; its folder's, for one the host hasn't named yet.
    public func projectName(_ named: DraftProject) -> String {
        if let project = project(named) { return project.name }
        return switch named {
        case .known: "Project"
        case .path(let path): URL(fileURLWithPath: path).lastPathComponent
        }
    }

    /// Saves a prompt box's text under `key` (empty deletes it). The draft as the host keeps it, or nil; throws when the
    /// request failed.
    ///
    /// A save the connection loses (`notSent` or `unconfirmed`) is kept and sent again after reconnecting, with its
    /// `at`, so the host's newer-save-wins rule settles it; a newer save of the same key replaces it. The host settles
    /// a repeat of one it already has.
    public func saveDraft(key: String, target: DraftTarget, text: MessageText, at: UInt64) async throws -> Draft? {
        let draft = UnsavedDraft(key: key, target: target, text: text, at: at)
        unsentWork.save(draft)
        // Not connected: kept, and sent once the link is.
        guard let connection, link.isConnected, loading == nil else {
            persist(withText: true)
            deliverOutbox()
            throw Connection.RequestError.notSent
        }
        // Another host's project, or this one hasn't said yet who it is: kept here, for its own.
        guard UnsentWork.takes(target, connectedHost) else {
            persist(withText: true)
            guard connectedHost != nil, !text.isEmpty else { throw Connection.RequestError.notSent }
            throw KeptSave(
                reason: "This was written for a project on another Mac. It stays on this device until that one is back."
            )
        }
        // The file has an older text of it, which a clearing, above all, mustn't leave there until the host answers.
        if filedTexts.contains(key) { persist() }
        // A message to its session made before it is still on its way: sending ends the session's draft on the host, so
        // this save waits its turn, in order, and hears the host's answer when it comes. Any other save goes at once.
        guard !unsentWork.waitsForMessage(draft) else {
            return try await withCheckedThrowingContinuation { continuation in
                textWaiters.removeValue(forKey: key)?.continuation.resume(throwing: Connection.RequestError.notSent)
                textWaiters[key] = (at, continuation)
                deliverOutbox()
            }
        }
        // Unanswered after `overdue`: written, whatever the link says yet.
        let overdue = connector.liveness.overdue
        let watch = Task { [weak self] in
            try? await Task.sleep(for: overdue)
            guard !Task.isCancelled, let self, self.unsavedDrafts.contains(draft) else { return }
            self.persist(withText: true)
        }
        defer { watch.cancel() }
        do {
            let kept = try await connection.saveDraft(key: key, target: target, text: text, at: at)
            unsentWork.answered(.text(draft))
            persist()
            return kept
        } catch let error as Connection.RequestError where error.isLost {
            persist(withText: true)
            throw error
        } catch {
            unsentWork.refused(.text(draft))
            persist()
            throw error
        }
    }

    /// A text save for another host's project wasn't sent, and stays on the device until that host is back, unless the box saves
    /// another text, or none, before.
    struct KeptSave: Error, CustomStringConvertible {
        let reason: String
        var description: String { reason }
    }

    // MARK: Images

    /// What became of an image added to or removed from a box.
    public enum ImageOutcome: Sendable, Equatable {
        /// The host has it now: the draft's images as the host keeps them.
        case attached([DraftImage])
        /// The host doesn't have it any more: the draft's images, or nil when the draft is gone.
        case removed([DraftImage]?)
        /// The host refused it (a type, a limit).
        case refused(DraftRefusal)
    }

    /// The boxes waiting to hear what became of their images, by image id: told once the host answers.
    @ObservationIgnored private var imageWatchers: [String: @MainActor (ImageOutcome) -> Void] = [:]
    /// Images' data until it's on the device (`UnsentWriter.storeImage`), so an upload never waits for the write.
    @ObservationIgnored private var images: [String: Data] = [:]

    /// Adds an image to its box: kept on the device, then uploaded in order (before a message sent from the box after
    /// it). `outcome` hears when the host has it, or refused it.
    public func attach(_ image: UnsentImage, data: Data, outcome: @escaping @MainActor (ImageOutcome) -> Void) {
        images[image.id] = data
        imageWatchers[image.id] = outcome
        unsentWork.attach(image)
        diagnostics.record("unsent.attach image=\(image.id) bytes=\(data.count)", detail: .info)
        let writer = writer
        Task { [weak self] in
            // The data before its entry, so a kept entry always has its image.
            do { try await writer.storeImage(image.id, data: data) } catch {
                self?.diagnostics.record("unsent.image_write_failed code=\((error as NSError).code)", detail: .info)
            }
            await self?.persist().value
            self?.deliverOutbox()
        }
    }

    /// Removes an image from its box. One that never left the device just goes; one the host may have (its upload went
    /// out, or the host listed it) is removed there in order. `outcome` hears when the host answers, if it must.
    public func detach(image: String, from draft: String, outcome: @escaping @MainActor (ImageOutcome) -> Void) {
        switch unsentWork.remove(image: image, from: draft) {
        case .local:
            imageWatchers[image] = nil
            images[image] = nil
            let writer = writer
            Task { await writer.discardImage(image) }
        case .queued:
            imageWatchers["detach:\(image)"] = outcome
            deliverOutbox()
        }
        persist()
    }

    /// The images still waiting for `draft`'s box, from this run or an earlier one.
    public func waitingImages(of draft: String) -> [UnsentImage] {
        unsentWork.images(of: draft)
    }

    /// The images of the messages from `draft`'s box still on their way: the host's draft has them until it sent the
    /// message, and the box doesn't.
    public func sendingImages(of draft: String) -> Set<String> {
        Set(outbox.filter { $0.draft == draft }.flatMap(\.images))
    }

    /// A waiting image's data: in memory, or kept on the device.
    public func waitingImage(_ id: String) async -> Data? {
        if let data = images[id] { return data }
        return await writer.image(id)
    }

    /// A box opened after its image was attached (an earlier run's) hears what becomes of it too.
    public func watch(image id: String, outcome: @escaping @MainActor (ImageOutcome) -> Void) {
        imageWatchers[id] = outcome
    }

    private func tell(_ key: String, _ outcome: ImageOutcome) {
        imageWatchers.removeValue(forKey: key)?(outcome)
    }

    /// One image of a draft, with its data.
    public func draftImage(key: String, image: String) async throws -> ImageData {
        try await read { try await $0.draftImage(key: key, image: image) }
    }

    /// Changes where a new session's draft runs, or sandbox or host; throws when it failed.
    public func retargetDraft(key: String, target: DraftTarget) async throws {
        try await require().retargetDraft(key: key, target: target)
    }

    /// What the host has for the key of a new session's box.
    public func newSessionDraft(_ key: String) -> NewSessionDraft {
        if let draft = drafts.first(where: { $0.key == key }) { return .draft(draft) }
        guard let (session, draft) = sessionDrafts.first(where: { $0.value.key == key }) else { return .none }
        if sessions.contains(where: { $0.key == session }) { return .session(session) }
        // A parent's chat took it as its first prompt; else the line that says it's submitted came before the list with its
        // session.
        return chat(running: session) == nil ? .draft(draft) : .none
    }

    /// What a session's prompt box holds on the host.
    public func draft(of session: SessionKey) -> Draft? { sessionDrafts[session] }

    /// Creates the session a saved new-session draft is for: its outcome (a session, or the repository's trust question
    /// first); throws when it failed.
    public func createSession(draft: String, expected: DraftTarget) async throws -> CreateOutcome {
        try await require().create(draft: draft, expected: expected)
    }

    /// Opens the chat of `subject`: its id; throws when it failed. No pi starts.
    public func openChat(_ subject: ChatSubject) async throws -> ChatID {
        try await read { try await $0.openChat(subject) }
    }

    /// A chat by its id, as the list has it.
    public func chat(_ id: ChatID) -> ChatEntry? {
        chats.first { $0.chat == id }
    }

    /// A session's entry by its key: one of the list's, or a chat's (which the list leaves out).
    public func entry(_ key: SessionKey) -> SessionEntry? {
        sessions.first { $0.key == key } ?? chats.lazy.compactMap(\.session).first { $0.key == key }
    }

    /// A project's own chat, once it has one.
    public func chat(of project: ProjectRef) -> ChatEntry? {
        chats.first { if case .project(let its) = $0.subject { its.id == project.id } else { false } }
    }

    /// The chat a session runs, when it's a chat's.
    public func chat(running key: SessionKey) -> ChatEntry? {
        chats.first { $0.session?.key == key }
    }

    /// What the window shows, for the chats around it.
    public enum ChatFocus: Sendable, Hashable {
        case chat(ChatID)
        case session(SessionKey)
        /// A session not created yet: its project.
        case project(ProjectRef)
        case nothing
    }

    /// The chats around what's on screen, nearest first, one level up from it: for a session, its parent Task's or Epic's
    /// chat (the nearest group it's in); for a parent Task's chat, its Epic's; then the project's, then the app's. A chat
    /// on screen is never one of them (it's already shown): from a project's chat only the app's is around, from the
    /// app's none.
    func chatsAround(_ focus: ChatFocus) -> [ChatEntry] {
        Self.chatsAround(focus, chats: chats, groups: sessionGroups, project: { self.entry($0)?.project })
    }

    nonisolated static func chatsAround(
        _ focus: ChatFocus, chats: [ChatEntry], groups: [SessionGroup], project projectOf: (SessionKey) -> ProjectRef?
    ) -> [ChatEntry] {
        var around: [ChatEntry] = []
        func add(_ chat: ChatEntry?) {
            if let chat, !around.contains(where: { $0.chat == chat.chat }) { around.append(chat) }
        }
        let byID = { (id: ChatID) in chats.first { $0.chat == id } }
        let projectChat = { (project: ProjectRef) in
            chats.first { if case .project(let its) = $0.subject { its.id == project.id } else { false } }
        }
        switch focus {
        case .chat(let id):
            if let parent = groups.lazy.compactMap({ $0.headChat(around: id) }).first { add(byID(parent)) }
            if let project = byID(id)?.subject.project { add(projectChat(project)) }
        case .session(let key):
            if let parent = groups.lazy.compactMap({ $0.headChat(holding: key) }).first { add(byID(parent)) }
            if let project = projectOf(key) { add(projectChat(project)) }
        case .project(let project):
            add(projectChat(project))
        case .nothing:
            break
        }
        add(chats.first { $0.subject == .app })
        switch focus {
        case .chat(let shown): around.removeAll { $0.chat == shown }
        case .session, .project, .nothing: break
        }
        return around
    }

    /// The project whose chat Project's Chat opens for what's on screen: a session's, a chat's (an Epic's chat runs in its
    /// project), or a new session's. None over the Assistant or the project's own chat, or with nothing on screen.
    public func projectOfChat(for focus: ChatFocus) -> ProjectRef? {
        Self.projectOfChat(for: focus, chats: chats, project: { self.entry($0)?.project })
    }

    nonisolated static func projectOfChat(
        for focus: ChatFocus, chats: [ChatEntry], project projectOf: (SessionKey) -> ProjectRef?
    ) -> ProjectRef? {
        switch focus {
        case .chat(let id):
            guard let subject = chats.first(where: { $0.chat == id })?.subject else { return nil }
            switch subject {
            case .app, .project: return nil
            case .parent(let project, _): return project
            }
        case .session(let key): return projectOf(key)
        case .project(let project): return project
        case .nothing: return nil
        }
    }

    /// The chat of the Epic or parent Task holding what's on screen: a session's nearest group's, or, for a parent Task's
    /// chat, its Epic's. None when nothing holds it.
    public func parentChat(for focus: ChatFocus) -> ChatID? {
        Self.parentChat(for: focus, groups: sessionGroups)
    }

    nonisolated static func parentChat(for focus: ChatFocus, groups: [SessionGroup]) -> ChatID? {
        switch focus {
        case .chat(let id): groups.lazy.compactMap { $0.headChat(around: id) }.first
        case .session(let key): groups.lazy.compactMap { $0.headChat(holding: key) }.first
        case .project, .nothing: nil
        }
    }

    /// The chat Floating Chat opens: the first chat around what the window shows. Over a chat, none when nothing is above
    /// it (the app's); elsewhere the list's first when nothing is around.
    public func floatingChat(for focus: ChatFocus) -> ChatID? {
        let nearest = chatsAround(focus).first?.chat
        switch focus {
        case .chat: return nearest
        case .session, .project, .nothing: return nearest ?? chats.first?.chat
        }
    }

    /// How a message to `session` goes: through its chat when it's a chat's session.
    private func route(of session: SessionKey) -> Outgoing.Route {
        chat(running: session).map { .chat($0.chat) } ?? .session
    }

    /// Stops a chat's session; its next message resumes it. Throws when it failed.
    public func stopChat(_ chat: ChatID) async throws {
        try await require().stopChat(chat)
    }

    /// Clear Context: the chat starts a new session now, the last exchanges carried over. Throws when it failed (a
    /// running chat refuses it until it's done).
    public func clearChat(_ chat: ChatID) async throws {
        _ = try await require().clearChat(chat)
    }

    /// Sets whether `gate` waits for the user in a chat; the others stay as the host has them. The list brings the change.
    /// Throws when it failed.
    public func setChatGate(_ chat: ChatID, _ gate: Gates.Gate, asks: Bool) async throws {
        try await require().setChatGates(chat, [gate: asks])
    }

    /// Sets a chat's models: its own, kept across its sessions until changed, or the followed default. `over` is the
    /// default the user changed a part of (`ChatModelsView.followed`). The list brings the change. Throws when it failed.
    public func chooseChatModels(_ chat: ChatID, _ models: ChatModels, over: ModelChoice? = nil) async throws {
        try await require().chooseChatModels(chat, models, over: over)
    }

    /// Sets which workflow gates wait for the user in a session; the list brings the change. Throws when it failed.
    public func setGates(_ session: SessionKey, _ gates: Gates) async throws {
        try await require().setGates(session, gates)
    }

    /// Reconnects, signs in to, or turns off or on one of a session's MCP servers. Throws when pi didn't take it.
    public func mcpServer(_ session: SessionKey, _ server: String, _ action: McpServerAction) async throws {
        try await require().mcpServer(session, server, action)
    }

    /// Opens, resets, or stops one of a session's project apps. Throws when the daemon refused or couldn't.
    public func projectApp(_ session: SessionKey, _ name: String, _ action: ProjectAppAction) async throws {
        try await require().projectApp(session, name, action)
    }

    /// Lists a chat in History again; throws when it failed.
    public func restoreChat(_ chat: ChatID) async throws {
        try await require().restoreChat(chat)
    }

    /// Deletes a chat in History for good; throws when it failed.
    public func deleteChat(_ chat: ChatID) async throws {
        try await require().deleteChat(chat)
    }

    /// A chat's essential memory. Throws when the host refuses or isn't connected.
    public func chatMemory(_ chat: ChatID) async throws -> MemoryView {
        try await read { try await $0.chatMemory(chat) }
    }

    /// Changes one memory entry, as the user: the memory after; throws when it failed.
    public func changeChatMemory(_ chat: ChatID, _ change: MemoryChange) async throws -> MemoryView {
        try await require().changeChatMemory(chat, change)
    }

    /// The exchange memory entry `entry` cites; nil for one the user wrote. Throws when it can't be read.
    public func chatMemorySource(_ chat: ChatID, entry: UInt32) async throws -> MemoryExchange? {
        try await read { try await $0.chatMemorySource(chat, entry: entry) }
    }

    /// Sends a chat's first message: it starts the chat's session. Later messages go to that session like any other
    /// (`send`). The session it went to, or the trust question; throws when it failed.
    public func startChat(_ chat: ChatID, text: MessageText, draft: String? = nil) async throws -> ChatSent {
        try await require().sendToChat(chat, messageID: UUID().uuidString, text: text, mode: .prompt, draft: draft)
    }

    /// Runs a failed session's steps again; `approve` is the commit whose protected-file changes the user approved.
    public func retry(_ session: SessionKey, approve: String? = nil) async throws {
        try await require().retry(session, approve: approve)
    }

    public func resume(_ session: SessionKey) async throws {
        try await require().resume(session)
    }

    /// Resumes a project's pi session file no record has: the key of the session it becomes; throws when it failed.
    public func resume(project: ProjectID, file: String) async throws -> SessionKey {
        try await require().resume(project: project, file: file).key
    }

    /// Discards a draft or a failed first run; cancels a failed resume.
    public func discardSession(_ session: SessionKey) async throws {
        try await require().discard(session)
    }

    public func rename(_ session: SessionKey, title: String) async throws {
        try await require().rename(session, title: title)
    }

    /// Marks a session unread, to keep it for later. A screen that shows it leaves it first (`ActionHandler.markUnread`).
    public func markUnread(_ session: SessionKey) async throws {
        try await require().markUnread(session)
    }

    /// The kinds of flags a session can have, in the order they're offered; none until the host's state is here.
    public var flagKinds: [SessionFlagKind] { daemon?.sessionFlags ?? [] }
    /// The word each session status shows.
    public var statusLabels: StatusLabels { daemon?.statusLabels ?? .builtIn }

    /// Flags a session with the kind of that key, or changes its flag: it stays until it's cleared. An empty note is none.
    public func flag(_ session: SessionKey, kind: String, note: String) async throws {
        try await require().flag(session, kind: kind, note: note)
    }

    public func clearFlag(_ session: SessionKey) async throws {
        try await require().clearFlag(session)
    }

    /// Every session with this kind of flag gets another one, or none.
    public func replaceFlag(_ kind: String, with: String?) async throws {
        try await require().replaceFlag(kind, with: with)
    }

    /// How many listed sessions and chats have this kind of flag.
    public func flagged(_ kind: String) -> Int {
        let own = sessions.filter { $0.flag?.key == kind }.map(\.key)
        let chats = chats.filter { $0.flag?.key == kind }.compactMap { $0.session?.key }
        return Set(own + chats).count
    }

    /// The models a session can use, and what it starts with. Throws when the host can't list them.
    public func models(for target: ModelsFor) async throws -> ModelList {
        let list = try await read { try await $0.models(for: target) }
        modelNames.remember(list, project: project(of: target))
        return list
    }

    /// The project a model list is for: a new session's, the session's, or the chat's (none for the app's, or for
    /// settings).
    private func project(of target: ModelsFor) -> ProjectID? {
        switch target {
        case .prompt(.target(.newSession(let session))): project(session.project)?.id
        case .prompt(.target(.session(let key))), .prompt(.session(let key)): entry(key)?.project?.id
        case .prompt(.chat(let id)): chat(id)?.subject.project?.id
        case .settings: nil
        }
    }

    /// The commands a prompt box offers after a `/`, as the host lists them now. Throws when it can't.
    public func commands(for place: PromptPlace) async throws -> [PromptCommand] {
        try await commandLists.load(for: place)
    }

    /// The last ones it listed there, while the app runs; nil before the first.
    public func keptCommands(for place: PromptPlace) -> [PromptCommand]? {
        commandLists.kept(for: place)
    }

    /// A complete model choice: a live session's pi takes Main's model and level and the session its reviewer; a failed
    /// first run saves it for its retry.
    public func choose(_ session: SessionKey, _ choice: ModelChoice) async throws {
        try await require().choose(session, choice)
    }

    /// Deletes a session for good, with pi's file: confirm with the user first.
    public func deleteSession(_ session: SessionKey) async throws {
        try await require().delete(session)
    }

    /// Deletes a project's pi session file no record has: confirm with the user first.
    public func deleteSessionFile(project: ProjectID, file: String) async throws {
        try await require().delete(project: project, file: file)
    }

    /// What deleting the worker at `path` would do, for the confirmation.
    public func workerDeleteCheck(_ path: String) async throws -> WorkerDeleteReply {
        try await read { try await $0.workerDeleteCheck(path) }
    }

    /// Deletes a worker the user confirmed: whether the host accepted it. Sent once more when its connection is lost, as
    /// a read is: sent again, it joins the same deletion or finds the worker gone.
    public func deleteWorker(_ check: WorkerDeleteCheck, deleteSessions: Bool) async throws -> WorkerDeleteOutcome {
        try await read { try await $0.deleteWorker(check, deleteSessions: deleteSessions) }
    }

    /// Keeps a worker whose deletion failed: its sessions are as they were, stopped.
    public func keepWorker(_ path: String) async throws {
        try await require().keepWorker(path)
    }

    /// Tries again to remove what's left of a deleted worker's files: the session list shows how it goes on.
    public func clearWorker(_ path: String) async throws {
        try await require().clearWorker(path)
    }

    /// Favorites and recent projects. Throws when the daemon refuses or isn't connected.
    public func projectsList() async throws -> Projects {
        try await read { try await $0.projects() }
    }

    /// Adds `project` to the host's favorites (`projects.favorites` in its host file) or removes it; the projects after.
    public func setFavorite(_ project: String, _ favorite: Bool) async throws -> Projects {
        try await require().setFavorite(project, favorite)
    }

    /// A project's workers, for the new-session sheet.
    public func projectWorkers(_ project: ProjectID) async throws -> [ProjectWorker] {
        try await read { try await $0.projectWorkers(project) }
    }

    /// A page of a project's stopped sessions, older than `before` when given.
    public func projectHistory(_ project: ProjectID, before: UInt64? = nil) async throws -> ProjectHistory {
        try await read { try await $0.projectHistory(project, before: before) }
    }

    /// One list (a tab) of a project's tracker issues, or why it has none.
    public func trackerIssues(_ project: ProjectID, list: TrackerList) async throws -> TrackerListing {
        try await read { try await $0.trackerIssues(project: project, list: list) }
    }

    /// The project's tracker issues `query` finds.
    public func searchTracker(_ project: ProjectID, query: String) async throws -> TrackerListing {
        try await read { try await $0.searchTracker(project: project, query: query) }
    }

    /// Records the user's answer to the trust question `needed`. Throws when it failed (for example, the repository or its
    /// grants changed since, so the question must be asked again).
    public func decideTrust(workspace: String, _ needed: TrustNeeded, _ decision: TrustDecision) async throws {
        try await require().decideTrust(workspace: workspace, needed, decision)
    }

    /// Every project under the daemon's workspace roots, in their folders. Throws when the daemon refuses (for example,
    /// no roots configured) or isn't connected; the error describes why.
    public func workspaceTree() async throws -> WorkspaceTree {
        try await read { try await $0.workspaceTree() }
    }

    /// Loads the page of older items before the watched model's first. The model with the page comes after, as every
    /// change does: `models` may not have it yet when this returns.
    public func loadEarlier(_ session: SessionKey) async -> EarlierLoad {
        do {
            let page = try await read { try await $0.loadEarlier(session) }
            guard let page else { return .loaded(more: false) }
            return .loaded(more: page.hasMore)
        } catch {
            diagnostics.record("earlier.failed session=\(session) error=\(Diagnostics.failure(error))")
            return .failed
        }
    }

    /// The newest messages of any session, running or not, with every word of `query`.
    public func searchSessions(_ query: String) async throws -> SearchResults {
        try await read { try await $0.searchSessions(query) }
    }

    /// Where `text` is in the whole conversation of a watched session, oldest first.
    public func find(_ session: SessionKey, _ sought: TextMatcher) async throws -> [FindMatch] {
        try await read { try await $0.find(session, sought) }
    }

    /// The item that shows `message` in a watched session's conversation; nil when it doesn't have it.
    public func locate(_ session: SessionKey, _ message: MessageRef) async throws -> ItemID? {
        try await read { try await $0.locate(session, message) }
    }

    /// Loads a watched session's conversation back to `item`, and returns once its model here has it; false when the
    /// conversation doesn't go back to it, or no screen shows the session any more.
    public func load(_ session: SessionKey, through item: ItemID) async throws -> Bool {
        let has = { self.models[session]?.items.contains { $0.id == item } ?? false }
        if has() { return true }
        guard try await read({ try await $0.load(session, through: item) }) else { return false }
        // The model with the pages comes after the reply, as every change does.
        for _ in 0..<200 where watchers[session] != nil {
            if has() { return true }
            try await Task.sleep(for: .milliseconds(5))
        }
        return has()
    }

    /// A tool call's full output; throws when it can't be read.
    public func toolOutput(_ session: SessionKey, callID: String) async throws -> JSON {
        try await read { try await $0.toolOutput(session, callID: callID) }
    }

    /// One image's data, or nil when it can't be read. Screens keep what they fetched (see PitonUI's ImageLibrary).
    public func image(_ session: SessionKey, id: ImageID) async -> ImageData? {
        do {
            return try await read { try await $0.image(session, id: id) }
        } catch {
            diagnostics.record("image.failed session=\(session) error=\(Diagnostics.failure(error))")
            return nil
        }
    }

    /// Code highlighted by the core, kept by content: ask once per finished block (a streaming block stays plain until
    /// it's closed). Throws when the connection is down; the caller shows the code plain.
    public func highlight(language: String?, code: String) async throws -> HighlightedCode {
        try await highlights.highlight(language: language, code: code)
    }

    /// The highlighted code kept for `code`, if any: what a view shows before it asks.
    public func cachedHighlight(language: String?, code: String) async -> HighlightedCode? {
        await highlights.cached(language: language, code: code)
    }

    /// The highlighted diffs of the files a question would change, in its subject's order, kept while the question shows:
    /// their content never changes then.
    public func fileReview(_ session: SessionKey, question: String) async throws -> [FileDiff] {
        let key = ReviewKey(session: session, question: question)
        if let kept = reviews[key] { return kept }
        let diffs = try await read { try await $0.fileReview(session, question: question) }
        let shown = Set(
            models.compactMap { key, model in
                model.state?.question.map { ReviewKey(session: key, question: $0.id) }
            })
        reviews = reviews.filter { shown.contains($0.key) }
        reviews[key] = diffs
        return diffs
    }

    /// An `edit` or `write` call's highlighted diff. Not kept here: the view that shows it keeps it, and the core keeps
    /// what it highlighted.
    public func toolDiff(_ session: SessionKey, callID: String) async throws -> FileDiff {
        try await read { try await $0.toolDiff(session, callID: callID) }
    }

    /// What the session's agent showed the user, oldest first.
    public func previews(_ session: SessionKey) async throws -> [Preview] {
        try await read { try await $0.previews(session) }
    }

    /// One variant's HTML, which the user opens: the host marks its revision seen, for every device.
    public func previewPage(_ page: PreviewPageRef) async throws -> Data {
        try await read { try await $0.previewPage(page) }
    }

    /// Begins a comment as a draft: its number. Repeated when its reply is lost: its key makes it one comment.
    public func addComment(_ comment: NewPreviewComment) async throws -> Int {
        try await read { try await $0.addComment(comment) }
    }

    /// A draft's text. Repeated when its reply is lost: the same text again changes nothing.
    public func editComment(_ of: PreviewCommentRef, text: String) async throws {
        try await read { try await $0.editComment(of, text: text) }
    }

    public func deleteComment(_ of: PreviewCommentRef) async throws { try await require().deleteComment(of) }

    /// Sends a preview's drafts to its session's agent. When the reply is lost, the comments themselves say whether they
    /// went: they're sent, or still drafts.
    public func sendComments(_ preview: PreviewID) async throws { try await require().sendComments(preview) }

    /// The files of the checkout a prompt box's session has or will have.
    public func files(for place: PromptPlace) async throws -> FileListing {
        try await read { try await $0.files(for: place) }
    }

    /// What a message in a prompt box can reference.
    public func references(for place: PromptPlace) async throws -> ReferenceChoices {
        async let listing = files(for: place)
        let agents = try await read { try await $0.agents(for: place) }
        switch try await listing {
        case .files(let listed): return ReferenceChoices(files: listed.files, agents: agents)
        case .noCheckout: return ReferenceChoices(files: [], agents: agents)
        }
    }

    /// Where a referenced agent is found when the session list doesn't have it; nil once it was deleted.
    public func find(_ agent: AgentAddress) async throws -> FoundSession? {
        try await read { try await $0.find(agent) }
    }

    /// The files of a live session's checkout, for the explorer.
    public func files(of session: SessionKey) async throws -> CheckoutFiles {
        switch try await files(for: .session(session)) {
        case .files(let files): return files
        case .noCheckout: throw Connection.RequestError.refused("This folder isn't in a Git checkout.")
        }
    }

    /// The unstaged and staged changes in the session's checkout.
    public func changes(_ session: SessionKey) async throws -> CheckoutChanges {
        try await read { try await $0.changes(session) }
    }

    /// One of the checkout's files; `preview`: only its first lines.
    public func file(_ session: SessionKey, path: String, preview: Bool) async throws -> FileContent<HighlightedCode> {
        try await read { try await $0.file(session, path: path, preview: preview) }
    }

    /// One changed file's diff; `preview`: only its first lines.
    public func changeDiff(
        _ session: SessionKey, path: String, scope: DiffScope, preview: Bool
    ) async throws -> FileContent<CodeDiff> {
        try await read { try await $0.changeDiff(session, path: path, scope: scope, preview: preview) }
    }

    // MARK: Connection

    /// The connection, when the link is connected; a request made otherwise was never sent.
    private func require() throws -> Connection {
        guard let connection, link.isConnected else { throw Connection.RequestError.notSent }
        return connection
    }

    /// A read: sent once more on the next connection when the first is lost with its connection, waiting up to
    /// `readWait` for one.
    ///
    /// What a request lost with its connection becomes is decided where the store makes it ("Lost replies" in
    /// docs/design.md): reads go through `read`, and a worker's deletion and the removal of scratch files, which are safe to
    /// repeat; other changes through `require`, failing `notSent` or `unconfirmed`; text
    /// saves through `saveDraft`, kept and sent again; messages through the outbox, sent again by id. Watches are
    /// redone by every reconnect (`prepare`).
    private func read<T: Sendable>(_ body: @escaping (Connection) async throws -> T) async throws -> T {
        do {
            return try await body(try await ready())
        } catch let error as Connection.RequestError where error.isLost {
            diagnostics.record("read.retry after=\(Diagnostics.failure(error))")
            do {
                return try await body(try await ready())
            } catch Connection.RequestError.notSent {
                // The retry never went out; whether the host got the request is what the first try says.
                throw error
            }
        }
    }

    /// The connection once the link is connected, waiting up to `readWait`; throws `notSent` when it isn't by then. A
    /// connection that just ended counts as gone even before `run` has seen it end, so a read lost with it waits for the
    /// next one instead of going out on it again.
    private func ready() async throws -> Connection {
        if let connection, link.isConnected, await connection.isOpen { return connection }
        guard runner != nil else { throw Connection.RequestError.notSent }
        let id = UUID()
        let timeout = Task { [weak self] in
            try? await Task.sleep(for: Self.readWait)
            guard !Task.isCancelled else { return }
            self?.readyWaiters.removeValue(forKey: id)?.resume(returning: nil)
        }
        defer { timeout.cancel() }
        let connection = await withCheckedContinuation { continuation in readyWaiters[id] = continuation }
        guard let connection else { throw Connection.RequestError.notSent }
        return connection
    }

    /// Opens a connection: the transport, then the hello.
    private func open(trace: Diagnostics) async throws -> Connection {
        try await Connection(
            transport: try await connector.open(trace.id), client: client, device: device, diagnosticID: trace.id,
            liveness: connector.liveness,
            draftAnswered: { [weak self, id = trace.id] in self?.take($0, over: id) })
    }

    /// What the host answered about a draft, over `connection`: every box and list shows it from now on.
    func take(_ answer: DraftAnswer, over connection: String) {
        guard hostDrafts.connection == connection, hostDrafts.take(answer) else { return }
        showDrafts()
    }

    /// The host at the other end of this connection, once it said so. `daemon` may still be an earlier one's.
    @ObservationIgnored private var connectedHost: String?

    /// The connection whose answers about drafts are taken.
    var draftConnection: String? { hostDrafts.connection }

    /// Shows the drafts as the host has them.
    private func showDrafts() {
        var (new, boxes): ([Draft], [SessionKey: Draft]) = ([], [:])
        for draft in hostDrafts.drafts {
            switch draft.target {
            case .session(let session): boxes[session] = draft
            case .newSession(let session):
                new.append(draft)
                if let project = draft.project, promptProjects[session.project] != project {
                    promptProjects[session.project] = project
                }
            }
        }
        new.sort { ($0.updatedAt, $1.key) > ($1.updatedAt, $0.key) }
        if drafts != new { drafts = new }
        if sessionDrafts != boxes { sessionDrafts = boxes }
        // A session without a title goes by its draft.
        show(sessions, chats: chats)
    }

    /// Shows the list's sessions and chats, those without a title by their draft's first line.
    private func show(_ sessions: [SessionEntry], chats: [ChatEntry]) {
        func named(_ entry: SessionEntry) -> SessionEntry {
            var entry = entry
            entry.promptLine = entry.title == nil ? sessionDrafts[entry.key]?.text.firstLine : nil
            return entry
        }
        let sessions = sessions.map(named)
        let chats = chats.map { chat in
            var chat = chat
            chat.session = chat.session.map(named)
            return chat
        }
        if self.sessions != sessions { self.sessions = sessions }
        if self.chats != chats { self.chats = chats }
    }

    /// The delay before attempt `failures + 1`: 0.5 s doubling to 15 s, each ±20 % so many clients don't retry in step.
    nonisolated static func retryDelay(failures: Int, jitter: Double = Double.random(in: -0.2...0.2)) -> Duration {
        let base = min(15.0, 0.5 * pow(2.0, Double(max(failures - 1, 0))))
        return .milliseconds(Int64(base * (1 + jitter) * 1000))
    }

    private func run() async {
        while !Task.isCancelled {
            switch link {
            case .offline:
                // No network: nothing to try until it's back (`networkChanged` ends the wait).
                await sleep(until: nil)
                continue
            case .connecting, .connected, .unresponsive, .retrying:
                break
            }
            transition(.connecting(attempt: failures + 1))
            let started = ContinuousClock.now
            let connection: Connection
            let trace: Diagnostics
            do {
                if let ready = replacement {
                    replacement = nil
                    (connection, trace) = ready
                    trace.record("connect.adopted_replacement", detail: .info)
                } else {
                    trace = Diagnostics()
                    let kind =
                        switch endpoint {
                        case .local: "local"
                        case .remote: "remote"
                        }
                    trace.record(
                        "connect.begin store=\(diagnostics.id) attempt=\(failures + 1) transport=\(kind)",
                        detail: .info)
                    connection = try await open(trace: trace)
                    trace.record("connect.transport_ready elapsed=\(started.duration(to: .now))")
                }
                self.connection = connection
                hostDrafts = HostDrafts(connection: trace.id, showing: hostDrafts.drafts)
                connectedHost = nil
                releaseMarks()
                work.reconnected()
                unsentWork.release()
                try await prepare(connection, trace: trace, started: started)
            } catch {
                Diagnostics().record(
                    "connect.failed elapsed=\(started.duration(to: .now)) error=\(Diagnostics.failure(error)) cancelled=\(Task.isCancelled)",
                    detail: .info)
                self.connection = nil
                if Task.isCancelled { return }
                failures += 1
                await retry(after: String(describing: error))
                continue
            }
            failures = 0
            // Connected: messages whose reply the drop lost (or sent while disconnected), then draft saves, go again.
            transition(.ready)
            for subject in work.watched { ask(for: subject) }
            for await event in connection.events {
                apply(event)
            }
            trace.record(
                "connect.ended elapsed=\(started.duration(to: .now)) cancelled=\(Task.isCancelled)", detail: .info)
            if self.connection === connection { self.connection = nil }
            // Saves waiting their turn are kept, and go on the next connection: their boxes hear they were lost. The link
            // still reads connected until `retry`, so the text is written explicitly.
            releaseTextWaiters()
            releaseMarks()
            persist(withText: true)
            if Task.isCancelled { return }
            // A replacement ready to take over is adopted at once.
            if replacement != nil { continue }
            failures = 1
            await retry(after: "connection lost")
        }
    }

    /// Subscribes to the session list and resumes what was watched before the drop (a catch-up, or a snapshot). A
    /// session that ended meanwhile (for example the daemon restarted) is refused: forget it, don't fail the
    /// connection. The link is connected only after this.
    private func prepare(_ connection: Connection, trace: Diagnostics, started: ContinuousClock.Instant) async throws {
        trace.record("connect.subscribing")
        try await connection.subscribeSessions()
        trace.record("connect.subscribed elapsed=\(started.duration(to: .now))", detail: .info)
        // An earlier connection's watches are asked for again.
        answered = []
        for key in Array(watched) {
            do {
                if let model = models[key], model.resumePoint != nil {
                    trace.record("watch.resume session=\(key) seq=\(model.seq)")
                    try await connection.resume(model)
                } else {
                    trace.record("watch.snapshot session=\(key)")
                    try await connection.watch(key)
                }
                if watchers[key] != nil { answered.insert(key) }
            } catch Connection.RequestError.refused {
                trace.record("watch.refused session=\(key)")
                forget(key)
            }
        }
        trace.record("connect.ready elapsed=\(started.duration(to: .now))", detail: .info)
    }

    /// Waits before the next attempt, unless woken (`wake`, the network coming back).
    private func retry(after error: String) async {
        let delay = Self.retryDelay(failures: failures)
        let at = ContinuousClock.now + delay
        transition(.ended(error: error, attempt: failures, at: at))
        diagnostics.record("connect.retry_scheduled delay=\(delay)")
        await sleep(until: at)
    }

    private func apply(_ event: Connection.Event) {
        switch event {
        case .sessions(let list):
            show(list.sessions.sorted(by: Self.order), chats: list.chats)
            sessionGroups = list.groups
            // A watched or kept session that isn't live any more (stopped, gone) has no view to follow: the screen
            // shows its state instead, and watches again when it's live, from a snapshot (its pi's view is new).
            // A chat's session is live through its chat's entry.
            let live = Set(
                (list.sessions + list.chats.compactMap(\.session)).filter { $0.live != nil }.map(\.key))
            // One read from its file is let go the other way round: as it goes live.
            for key in Array(watched) + kept.sessions where live.contains(key) == stopped.contains(key) {
                forget(key)
            }
            diagnostics.record("list.applied \(Diagnostics.summary(list))")
        case .drafts(let all):
            hostDrafts.receive(all)
            showDrafts()
        case .draft(let change):
            hostDrafts.receive(change)
            showDrafts()
        case .session(let model):
            guard watchers[model.session] != nil else { return }
            if models[model.session] == nil {
                diagnostics.record(
                    "watch.model_shown session=\(model.session) seq=\(model.seq) items=\(model.items.count)")
            }
            models[model.session] = model
            watchFailures[model.session] = nil
            if landing.settle(with: model) {
                diagnostics.record("outbox.landed session=\(model.session)", detail: .info)
            }
        case .work(let update):
            if let missed = work.receive(update) { ask(for: missed) }
            passMarks()
        case .reached(let mark):
            marks.came = mark
            passMarks()
        case .notification(let notification):
            notify?(notification)
        case .daemon(let state):
            daemon = state
            if connectedHost != state.hostID {
                connectedHost = state.hostID
                // What waited to hear whose projects these are. A save made from now on goes by itself.
                if unsentWork.next(on: connectedHost) != nil { deliverOutbox() }
            }
            // The host's shared client preferences, for starting offline.
            ClientPreferences().cache(state)
            #if os(macOS)
                // The Mac app's own file capture follows the host policy.
                AppLogging.shared.follow(state.logging.policy)
            #endif
        case .resyncing:
            break
        case .context(let line):
            guard watchers[line.session] != nil else { return }
            contexts[line.session] = line.context
        case .unresponsive:
            transition(.unresponsive)
            // Not known to be live: text the host hasn't answered goes to the device.
            persist(withText: true)
        case .responsive:
            transition(.responsive)
        }
    }

    /// Newest first by creation, whatever the state, so a session never moves as it works, waits, or stops; of two
    /// created at once, the later key first.
    nonisolated static func order(_ a: SessionEntry, _ b: SessionEntry) -> Bool {
        (a.createdAt, a.key) > (b.createdAt, b.key)
    }

    /// The session picker's rows (⌘T): the unread sessions and chats first, then those with a flag of high priority,
    /// then the rest, then those with one of low priority (`FlagPriority`). All in the same order: the live sessions and chats needing input, the drafts of sessions not created yet, then the working
    /// and the idle ones, then the chats and flagged sessions that aren't running, then the chats never used; within each
    /// group, the latest activity first (a live session's last status change, a draft's last edit, a chat's or a session's
    /// last message). Sessions on their way out (stopping) or not running (creating, failed, stopped) aren't offered
    /// unless they're flagged: the sidebar has them. Every chat is: it's always there.
    public var switchable: [Switchable] {
        Self.switchable(sessions, drafts: drafts, chats: chats)
    }

    nonisolated static func switchable(
        _ sessions: [SessionEntry], drafts: [Draft], chats: [ChatEntry] = []
    ) -> [Switchable] {
        let live = sessions.compactMap { session -> Switchable? in
            let flagged = session.flag == nil ? nil : Switchable.flagged(session)
            guard let live = session.live else { return flagged }
            switch live.status {
            case .needsInput, .working, .idle: return .session(session, live)
            case .stopping: return flagged
            }
        }
        let drafted = drafts.compactMap { draft -> Switchable? in
            draft.project.map { .draft(draft, project: $0) }
        }
        let chatted = chats.map(Switchable.chat)
        return (live + drafted + chatted).sorted { a, b in
            if a.marked != b.marked { return a.marked < b.marked }
            return a.group != b.group ? a.group < b.group : (a.activeAt, a.id) > (b.activeAt, b.id)
        }
    }

    /// The Assistant, which the sidebar puts above every project.
    public var appChat: ChatEntry? {
        chats.first { $0.subject == .app }
    }

    /// The sidebar lists projects by name. Each shows its chat with its threads, then drafts, then other sessions.
    /// Threads and other sessions each run newest first by creation, regardless of state or checkout.
    /// A project is listed while it has sessions (a parent's chat's too) or drafts, or when it's a favorite.
    public var projects: [ProjectGroup] {
        Self.group(sessions, drafts: drafts, groups: sessionGroups, chats: chats)
    }

    nonisolated static func group(
        _ sessions: [SessionEntry], drafts: [Draft] = [], groups sessionGroups: [SessionGroup] = [],
        chats: [ChatEntry] = []
    ) -> [ProjectGroup] {
        let byProject = Dictionary(grouping: sessions, by: \.project?.id)
        let draftsByProject = Dictionary(grouping: drafts, by: \.project?.id)
        let projectChats: [ProjectID: ChatEntry] = chats.reduce(into: [:]) { index, chat in
            if case .project(let project) = chat.subject { index[project.id] = chat }
        }
        let chatsByID = Dictionary(uniqueKeysWithValues: chats.map { ($0.chat, $0) })
        let favorites = projectChats.values.filter(\.favorite).compactMap(\.subject.project)
        // An unread chat shows its project, so what the app's icon counts can be found; so does a flagged one.
        let marked = chats.filter { $0.unread || $0.flag != nil }.compactMap(\.subject.project)
        // A parent's chat's session isn't among `sessions`: an Epic started where nothing else runs lists its project.
        let parents = chats.compactMap { chat -> ProjectRef? in
            switch chat.subject {
            case .parent(let project, _): chat.session == nil ? nil : project
            case .app, .project: nil
            }
        }
        let listed =
            sessions.compactMap(\.project) + drafts.compactMap(\.project) + favorites + marked + parents
        let projects = Dictionary(listed.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let groups = projects.values.map { project in
            let all = (byProject[project.id] ?? []).sorted(by: order)
            let threads = all.filter { $0.kind == .thread }
            let sessions = all.filter { $0.kind != .thread }
            return ProjectGroup(
                project: project, chat: projectChats[project.id], threads: threads, sessions: sessions,
                drafts: draftsByProject[project.id] ?? [],
                rows: ProjectRow.rows(
                    sessions,
                    // A group's sessions are one project's; one with only a chat is its chat's project's.
                    groups: sessionGroups.filter { ($0.project(chatsByID) ?? project).id == project.id },
                    chats: chatsByID))
        }
        return groups.sorted { a, b in
            switch a.name.localizedStandardCompare(b.name) {
            case .orderedAscending: true
            case .orderedDescending: false
            // Two checkouts of the same name: by path, and two projects that had one path: the later one first.
            case .orderedSame: a.path == b.path ? a.id > b.id : a.path < b.path
            }
        }
    }
}

/// The sessions no longer watched whose models the store keeps, at most `limit`, most recently unwatched last: a session
/// switched back to shows at once. Watching one takes it out; keeping one more drops the oldest.
struct KeptSessions: Sendable, Equatable {
    let limit: Int
    private(set) var sessions: [SessionKey] = []

    init(limit: Int) {
        self.limit = limit
    }

    /// Keeps `session` as the most recent; the session dropped to make room, if any.
    mutating func keep(_ session: SessionKey) -> SessionKey? {
        sessions.removeAll { $0 == session }
        sessions.append(session)
        guard sessions.count > limit else { return nil }
        return sessions.removeFirst()
    }

    /// Takes `session` out (it's watched again, or gone): whether it was kept.
    mutating func take(_ session: SessionKey) -> Bool {
        guard let index = sessions.firstIndex(of: session) else { return false }
        sessions.remove(at: index)
        return true
    }
}

/// A row of the session picker (⌘T): a live session, a flagged one that isn't, a draft of a session not created yet, or a
/// chat.
public enum Switchable: Sendable, Hashable, Identifiable {
    case session(SessionEntry, LiveSession)
    /// A flagged session that isn't running: the user meant to come back to it.
    case flagged(SessionEntry)
    case draft(Draft, project: ProjectRef)
    case chat(ChatEntry)

    public var id: String {
        switch self {
        case .session(let session, _), .flagged(let session): "session:\(session.key)"
        case .draft(let draft, _): "draft:\(draft.key)"
        case .chat(let chat): "chat:\(chat.chat)"
        }
    }

    /// Nil for the Assistant.
    public var project: ProjectRef? {
        switch self {
        case .session(let session, _), .flagged(let session): session.project
        case .draft(_, let project): project
        case .chat(let chat): chat.subject.project
        }
    }

    /// Whether something happened in it the user hasn't seen: listed before everything seen. A draft is the user's own.
    public var unread: Bool {
        switch self {
        case .session(let session, _), .flagged(let session): session.unread
        case .draft: false
        case .chat(let chat): chat.unread
        }
    }

    /// The user's flag on it. A draft has none.
    public var flag: SessionFlag? {
        switch self {
        case .session(let session, _), .flagged(let session): session.flag
        case .draft: nil
        case .chat(let chat): chat.flag
        }
    }

    /// Where the user's marks put it: the unread first, whatever their flag, then by the flag's priority. One without a
    /// flag, or whose flag's kind is gone, is as one of normal priority.
    var marked: Int {
        if unread { return 0 }
        return switch flag?.kind?.priority ?? .normal {
        case .high: 1
        case .normal: 2
        case .low: 3
        }
    }

    /// Its group in the picker, among those marked as it is: needing input, drafts (waiting on the user to
    /// send them), working, idle, then chats and flagged sessions that aren't running, then chats never used.
    var group: Int {
        func of(_ status: SessionStatus) -> Int {
            switch status {
            case .needsInput: 0
            case .working: 2
            case .idle: 3
            case .stopping: 4
            }
        }
        switch self {
        case .session(_, let live): return of(live.status)
        case .flagged: return 5
        case .draft: return 1
        case .chat(let chat):
            if let live = chat.live { return of(live.status) }
            return chat.messageAt == nil ? 6 : 5
        }
    }

    /// Its last activity, in Unix milliseconds: a live session's last status change, a draft's last edit, a chat's
    /// running session's, else its last message, as one that isn't running.
    var activeAt: UInt64 {
        switch self {
        case .session(_, let live): live.activeAt
        case .flagged(let session): session.messageAt ?? session.updatedAt
        case .draft(let draft, _): draft.updatedAt
        case .chat(let chat): chat.live?.activeAt ?? chat.messageAt ?? 0
        }
    }
}

/// A project's sidebar section: its chat and threads, drafts, then its other sessions.
public struct ProjectGroup: Sendable, Hashable, Identifiable {
    public let project: ProjectRef
    /// The project's chat, its first row; nil when the daemon hasn't listed one.
    public let chat: ChatEntry?
    /// Its threads (sessions at the source), newest first by creation: under the project's chat.
    public let threads: [SessionEntry]
    /// Its other sessions, newest first by creation across all checkouts.
    public let sessions: [SessionEntry]
    /// Its sessions not created yet, newest first.
    public let drafts: [Draft]
    /// The list's rows: its groups and the sessions in none, together, newest first by creation. A group keeps its place
    /// as its children's sessions come and go.
    public let rows: [ProjectRow]

    public var id: ProjectID { project.id }
    public var name: String { project.name }
    /// Its source checkout.
    public var path: String { project.path }
    public var sessionCount: Int { threads.count + sessions.count + drafts.count }

    /// The project's chat with the threads `shown` keeps under it, as the list's rows: the chat's row heads them with
    /// the groups' rails, as a parent's chat heads its Tasks. Its row alone, with no rail, when none is shown. Without a
    /// chat, the threads alone, each a row of its own: another project can have the path by now, and the chat with it.
    public func chatLines(_ shown: (SessionEntry) -> Bool) -> [GroupLine] {
        let kept = threads.filter(shown)
        guard let chat else {
            return kept.map { GroupLine(item: .session($0), rails: [], opensGroup: false, covers: nil) }
        }
        var lines = [GroupLine(item: .projectChat(chat), rails: [], opensGroup: !kept.isEmpty, covers: nil)]
        for (index, thread) in kept.enumerated() {
            let rail: GroupLine.Rail = index == kept.count - 1 ? .turn : .through
            lines.append(GroupLine(item: .session(thread), rails: [rail], opensGroup: false, covers: nil))
        }
        return lines
    }

    /// How many of its sessions and chats are unread: its header's bell.
    public var unread: Int {
        let heads = rows.reduce(into: chat?.unread == true ? 1 : 0) { count, row in
            switch row {
            case .session: break
            case .group(let group): count += group.unreadChats
            }
        }
        return heads + (threads + sessions).count(where: \.unread)
    }

    /// Its sessions waiting on the user, by why: its header's badges, since the order doesn't show them.
    public var waiting: Waiting {
        (threads + sessions).reduce(into: Waiting()) { counts, session in
            switch session.waitReason {
            case .needsInput?: counts.needsInput += 1
            case .failed?: counts.failed += 1
            case nil: break
            }
        }
    }

    /// How many of a project's sessions wait on the user, per reason.
    public struct Waiting: Sendable, Hashable {
        public var needsInput = 0
        public var failed = 0
    }
}

/// Why a session waits on the user.
public enum WaitReason: Sendable, Hashable {
    /// Its agent asks something.
    case needsInput
    /// A run failed.
    case failed
}

/// A row of a project's list: a session, or a group of sessions under their parent.
public enum ProjectRow: Sendable, Hashable, Identifiable {
    case session(SessionEntry)
    case group(GroupedSessions)

    public var id: String {
        switch self {
        case .session(let session): Self.id(ofSession: session.key)
        case .group(let group): "group:\(group.parent.id)"
        }
    }

    /// The id of a session's row, in a group (`GroupLine`) or in none: what the list scrolls to.
    public static func id(ofSession key: SessionKey) -> String { "session:\(key)" }

    /// Its sessions, top to bottom, nested groups' included.
    public var sessions: [SessionEntry] {
        switch self {
        case .session(let session): [session]
        case .group(let group): group.sessions
        }
    }

    /// The daemon's groups and the `sessions` in none, newest first by creation; of those created at once, the sessions
    /// first, each in the order given. A group's creation is the daemon's (its parent's chat's, else its oldest
    /// session's), never its newest session's, so starting or removing a child's session doesn't move it. Membership and
    /// nesting are the daemon's too; a group with neither a session here nor a chat is left out.
    static func rows(
        _ sessions: [SessionEntry], groups: [SessionGroup], chats: [ChatID: ChatEntry] = [:]
    ) -> [ProjectRow] {
        let byKey = Dictionary(uniqueKeysWithValues: sessions.map { ($0.key, $0) })
        let grouped = Set(groups.flatMap(\.keys))
        let loose = sessions.filter { !grouped.contains($0.key) }
            .map { (createdAt: $0.createdAt, row: ProjectRow.session($0)) }
        let gathered = groups.compactMap { group in
            GroupedSessions(group, sessions: byKey, chats: chats)
                .map { (createdAt: group.createdAt, row: ProjectRow.group($0)) }
        }
        return (loose + gathered).enumerated()
            .sorted { a, b in
                a.element.createdAt != b.element.createdAt
                    ? a.element.createdAt > b.element.createdAt : a.offset < b.offset
            }
            .map(\.element.row)
    }
}

/// One row of a parent's group in the session list: what it shows, and how each enclosing group's hairline passes it,
/// outermost first (`rails.count` is its depth).
public struct GroupLine: Sendable, Hashable, Identifiable {
    public enum Item: Sendable, Hashable {
        /// A group's head: its parent's chat.
        case chat(ChatEntry, parent: SessionGroup.Parent)
        /// The project's chat, heading its threads.
        case projectChat(ChatEntry)
        /// A group's head before it has a chat: the parent's kind, reference, and title.
        case header(SessionGroup.Parent)
        case session(SessionEntry)
        /// A shipped session under the next line's card: only its first line shows.
        case covered(SessionEntry, ShippedPile)
        /// Over an expanded pile's sessions, to collapse it.
        case pile(ShippedPile)
    }

    /// How a group's hairline passes a row: down beside it to a later sibling, turning into it (the group's last child),
    /// beside a row inside a nested child group that isn't the last, or not at all (past its last child).
    public enum Rail: Sendable, Hashable {
        case through, turn, beside, none
    }

    public let item: Item
    public var rails: [Rail]
    /// A group's head with children below it: its own hairline starts under it.
    public let opensGroup: Bool
    /// The session of the line before, when this one's card covers it.
    public let covers: SessionKey?

    public var depth: Int { rails.count }

    /// The last row of its outermost group: no group's rail runs on past it, so the next row is outside them all. The
    /// list spaces it from what follows as any other row.
    public var closesGroup: Bool {
        !rails.isEmpty && !opensGroup
            && rails.allSatisfy { rail in
                switch rail {
                case .turn, .none: true
                case .through, .beside: false
                }
            }
    }

    public var id: String {
        switch item {
        // By the chat: two projects can each have one for the same parent.
        case .chat(let chat, _), .projectChat(let chat): "chat:\(chat.chat)"
        case .header(let parent): "group:\(parent.id)"
        case .session(let session), .covered(let session, _): ProjectRow.id(ofSession: session.key)
        case .pile(let pile): "pile:\(pile.sessions.map(String.init).joined(separator: ","))"
        }
    }
}

extension SessionGroup {
    /// Its project: its chat's (the daemon groups by project), when the list has the chat.
    func project(_ chats: [ChatID: ChatEntry]) -> ProjectRef? {
        self.chats.lazy.compactMap { chats[$0]?.subject.project }.first
    }
}

/// A parent's sessions as the list draws them: its chat as the head, then what it holds (its own and its children's
/// sessions, a nested parent Task's group included).
public struct GroupedSessions: Sendable, Hashable {
    public let parent: SessionGroup.Parent
    /// The parent's chat: the group's head; nil draws a header with the parent's kind, reference, and title.
    public let chat: ChatEntry?
    public let children: [Child]

    public indirect enum Child: Sendable, Hashable, Identifiable {
        case session(SessionEntry)
        case group(GroupedSessions)

        public var id: String {
            switch self {
            case .session(let session): ProjectRow.id(ofSession: session.key)
            case .group(let group): "group:\(group.parent.id)"
            }
        }
    }

    public init(parent: SessionGroup.Parent, chat: ChatEntry?, children: [Child]) {
        self.parent = parent
        self.chat = chat
        self.children = children
    }

    /// The daemon's group with its sessions and chat; sessions the list doesn't have are skipped, and a group left with
    /// neither a session nor a chat is nil.
    init?(_ group: SessionGroup, sessions byKey: [SessionKey: SessionEntry], chats: [ChatID: ChatEntry] = [:]) {
        let children = group.children.compactMap { child -> Child? in
            switch child {
            case .session(let key): byKey[key].map(Child.session)
            case .group(let nested): GroupedSessions(nested, sessions: byKey, chats: chats).map(Child.group)
            }
        }
        let chat = group.chat.flatMap { chats[$0] }
        guard chat != nil || !children.isEmpty else { return nil }
        self.init(parent: group.parent, chat: chat, children: children)
    }

    /// How many of its chats are unread: its own, and its nested groups'.
    var unreadChats: Int {
        children.reduce(chat?.unread == true ? 1 : 0) { count, child in
            switch child {
            case .session: count
            case .group(let group): count + group.unreadChats
            }
        }
    }

    /// Every session, top to bottom.
    public var sessions: [SessionEntry] {
        children.flatMap { child -> [SessionEntry] in
            switch child {
            case .session(let session): [session]
            case .group(let group): group.sessions
            }
        }
    }

    /// The group as the list's rows, one per item, top to bottom: its head (the chat, or a header), then each child at
    /// one level deeper, a nested group's own rows inside it. Each row says how every enclosing group's rail passes it
    /// (`rails`), so the rows draw the groups' hairlines between them. `shipped` says how its shipped sessions show: in
    /// piles, a session's row is covered, or its expanded pile has a row of its own over it.
    public func lines(shipped: ShippedCards) -> [GroupLine] { lines(rails: [], covers: nil, shipped: shipped) }

    private func lines(rails: [GroupLine.Rail], covers: SessionKey?, shipped: ShippedCards) -> [GroupLine] {
        let head: GroupLine.Item =
            switch chat {
            case .some(let chat): .chat(chat, parent: parent)
            case nil: .header(parent)
            }
        var out = [GroupLine(item: head, rails: rails, opensGroup: !children.isEmpty, covers: covers)]
        var coveredPiles: [Int: ShippedPile] = [:]
        var expandedPiles: [Int: ShippedPile] = [:]
        switch shipped {
        case .whole: break
        case .piled(let expanded):
            for place in ShippedPile.places(among: children) {
                if expanded.isDisjoint(with: place.pile.sessions) {
                    for index in place.covered { coveredPiles[index] = place.pile }
                } else {
                    expandedPiles[place.run.lowerBound] = place.pile
                }
            }
        }
        /// The session the next child's card covers.
        var under: SessionKey?
        for (index, child) in children.enumerated() {
            let last = index == children.count - 1
            // The rail of this group past its child: it turns into the last one, and runs on past the others.
            let own = rails + [last ? GroupLine.Rail.turn : .through]
            if let pile = expandedPiles[index] {
                out.append(GroupLine(item: .pile(pile), rails: rails + [.through], opensGroup: false, covers: nil))
            }
            let covers = under
            under = nil
            switch child {
            case .session(let session):
                let item: GroupLine.Item
                if let pile = coveredPiles[index] {
                    item = .covered(session, pile)
                    under = session.key
                } else {
                    item = .session(session)
                }
                out.append(GroupLine(item: item, rails: own, opensGroup: false, covers: covers))
            case .group(let nested):
                var nestedLines = nested.lines(rails: own, covers: covers, shipped: shipped)
                // Below a nested group's head this group's rail runs on beside its rows, or not at all past the last.
                for i in nestedLines.indices.dropFirst() {
                    nestedLines[i].rails[rails.count] = last ? .none : .beside
                }
                out += nestedLines
            }
        }
        return out
    }

    /// The group with only the sessions `shown` keeps; nil when neither a session is left nor a chat `keeping` keeps: one
    /// it doesn't stays over the sessions left.
    public func filtered(
        _ shown: (SessionEntry) -> Bool, keeping: (ChatEntry) -> Bool = { _ in true }
    ) -> GroupedSessions? {
        let children = self.children.compactMap { child -> Child? in
            switch child {
            case .session(let session): shown(session) ? child : nil
            case .group(let group): group.filtered(shown, keeping: keeping).map(Child.group)
            }
        }
        guard chat.map(keeping) == true || !children.isEmpty else { return nil }
        return GroupedSessions(parent: parent, chat: chat, children: children)
    }
}

extension SessionEntry {
    /// Why it waits on the user, or nil when it doesn't.
    public var waitReason: WaitReason? {
        switch state {
        case .live(let live):
            switch live.status {
            case .needsInput: .needsInput
            case .idle, .working, .stopping: nil
            }
        case .failed, .deleteFailed, .clearFailed: .failed
        case .creating, .stopped, .deleting: nil
        }
    }
}
