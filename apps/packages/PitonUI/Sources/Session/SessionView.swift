import PitonKit
import SwiftUI

/// One session: a live one's conversation; a stopped one's, only to be read, with Resume under it (`StoppedBar`);
/// otherwise its state (`SessionStateView`): its progress or a failure. A standalone session has its title and its menu: on the Mac a heading in the conversation column
/// (`SessionHeading`, its project over its title), on iOS the navigation bar. A chat's session shows the chat's own
/// (`ChatView`), and the floating panel has a header (`FloatingPanel`), so there it leaves them out (`chrome: .none`).
public struct SessionView: View {
    /// What the session shows of itself over its screen.
    enum Chrome {
        /// Its title and its menu (`SessionMenu`).
        case session
        /// Nothing: the screen around it has its own (a chat's, the floating panel's).
        case none
    }

    let store: Store
    let session: SessionKey
    var chrome: Chrome = .session
    @Environment(\.imageLibraries) private var images

    public init(store: Store, session: SessionKey) {
        self.store = store
        self.session = session
    }

    init(store: Store, session: SessionKey, chrome: Chrome) {
        self.store = store
        self.session = session
        self.chrome = chrome
    }

    private var entry: SessionEntry? { store.entry(session) }

    public var body: some View {
        switch chrome {
        case .session: content.sessionChrome(session, entry: entry)
        case .none: content
        }
    }

    private var content: some View {
        Group {
            switch entry?.state {
            case .stopped?:
                ConversationView(
                    store: store, session: session, draft: nil, footer: .stopped(.session),
                    images: images?.library(for: session) ?? ImageLibrary(store: store))
            case .creating?, .failed?, .deleting?, .deleteFailed?, .clearFailed?:
                if let entry {
                    // One view per run: a first run's box stays put (and keeps what's typed) from its steps to its
                    // failure and back; a resume is another.
                    SessionStateView(store: store, session: entry).id("\(session)-\(entry.state.screen)")
                }
            case .live?, nil:
                ConversationView(
                    store: store, session: session, draft: entry?.draft, footer: .prompt,
                    images: images?.library(for: session) ?? ImageLibrary(store: store))
            }
        }
    }
}

/// A conversation the session list doesn't have, opened from a search: only to be read, under its own heading,
/// or none where the screen around it has one (the floating panel's).
struct PastConversationView: View {
    let store: Store
    let past: PastConversation
    var chrome: SessionView.Chrome = .session
    @Environment(\.imageLibraries) private var images
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        switch chrome {
        case .session: headed
        case .none: conversation
        }
    }

    private var conversation: some View {
        ConversationView(
            store: store, session: past.session, draft: nil, footer: .stopped(past.stopped),
            images: images?.library(for: past.session) ?? ImageLibrary(store: store))
    }

    @ViewBuilder private var headed: some View {
        let project = past.project.map(SessionHeading.projectName)
        #if os(macOS)
            conversation.sessionHeading(.past(past), project: project, title: past.title)
        #else
            conversation.barTitle(past.title, phone: .inline)
                .navigationSubtitle(project ?? "")
                .toolbar {
                    ToolbarItem(placement: .primaryAction) {
                        Button("Find", systemImage: "magnifyingglass") { actions.finder(past.session).open() }
                            .buttonStyle(PitonButton(.glyph, role: .quiet))
                    }
                    .sharedBackgroundVisibility(.hidden)
                }
        #endif
    }
}

extension View {
    /// A standalone session's title and every action on it in one menu: on the Mac the detail's heading, on the
    /// conversation column; on iOS the navigation bar.
    @ViewBuilder
    fileprivate func sessionChrome(_ session: SessionKey, entry: SessionEntry?) -> some View {
        #if os(macOS)
            self.sessionHeading(
                .session(session),
                project: entry.map { SessionHeading.projectName($0.project) },
                title: entry?.displayTitle ?? "Session")
        #else
            // In the bar: a large title stays over the conversation's top and never collapses, since the conversation's
            // scroll view isn't the one the navigation bar tracks.
            self.barTitle(entry?.displayTitle ?? "Session", phone: .inline)
                // Its project under the title, as the Mac's heading has it over: on the phone the title alone doesn't say
                // where you are.
                .navigationSubtitle(entry.map { SessionHeading.projectName($0.project) } ?? "")
                .toolbar {
                    ToolbarItem(placement: .primaryAction) { PreviewsButton(session: session) }
                        .sharedBackgroundVisibility(.hidden)
                    ToolbarItem(placement: .primaryAction) {
                        if entry != nil {
                            Menu {
                                SessionMenuItems(target: .session(session))
                            } label: {
                                Label("Session", systemImage: "ellipsis.circle")
                            }
                        }
                    }
                }
        #endif
    }
}

/// A session's conversation: a live one's, with the question it asks and the prompt box, or a stopped one's, only to be
/// read (`StoppedBar`). Find's bar shows right over the prompt box (`FindBar`).
struct ConversationView: View {
    /// What's over the conversation's bottom.
    enum Footer {
        case prompt
        case stopped(StoppedConversation)
        /// Nothing: the search view shows it, a running session's too, only to be read. It has a finder of its own.
        case search(FindBarModel)
    }

    @Environment(\.theme) private var theme
    let store: Store
    let session: SessionKey
    /// The host's copy of the prompt box's draft.
    let hostDraft: SessionDraft?
    /// The prompt box's text: a draft the host keeps, so it's there on every device and after a restart.
    @State private var draft: PromptDraft
    /// The prompt box's images, kept with its draft.
    @State private var attachments: DraftImages
    /// The prompt box's top, in global coordinates (0 until measured): a drag from the history that reaches it hides the
    /// on-screen keyboard.
    @State private var boxTop: CGFloat = 0
    /// The conversation is the AppKit or UIKit list (`ConversationList`): where it is, the last command given it, how far
    /// it's scrolled from its top, and the prompt box's height (nil until measured), which the list leaves room for at its
    /// bottom.
    @State private var listPosition: ConversationPosition?
    @State private var listCommand: ConversationListCommand?
    @State private var listScrolled: CGFloat = 0
    @State private var boxHeight: CGFloat?
    /// The conversation's area and the prompt box alone: what's left between them is a question's.
    @State private var areaHeight: CGFloat?
    @State private var promptHeight: CGFloat?
    @Environment(ActionHandler.self) private var actions
    @Environment(\.inModal) private var inModal
    @Environment(\.typography) private var typography
    #if os(iOS)
        @Environment(\.horizontalSizeClass) private var width
    #endif
    /// The session's images, fetched once while the store keeps the session (`ImageLibraries`).
    let images: ImageLibrary
    private let footer: Footer

    init(store: Store, session: SessionKey, draft: SessionDraft?, footer: Footer, images: ImageLibrary) {
        self.store = store
        self.session = session
        self.footer = footer
        self.hostDraft = draft
        let box = PromptDraft(
            store: store, target: .session(session), key: draft?.key ?? UUID().uuidString, existing: draft?.text)
        _draft = State(initialValue: box)
        _attachments = State(initialValue: DraftImages(store: store, draft: box, attached: draft?.images ?? []))
        self.images = images
    }

    private var model: SessionModel? { store.models[session] }
    private var finder: FindBarModel {
        switch footer {
        case .prompt, .stopped: actions.finder(session)
        case .search(let finder): finder
        }
    }
    /// Whether it's the search view's: read beside the session's own screen, whose place and questions it leaves alone.
    private var isSearch: Bool {
        switch footer {
        case .search: true
        case .prompt, .stopped: false
        }
    }

    /// Whether something under the conversation is typed in: the prompt box, or a stopped session's find bar or
    /// flag's note.
    private var hasPrompt: Bool {
        switch footer {
        case .prompt: true
        case .stopped: finder.isOpen || actions.writesNote(of: session)
        case .search: false
        }
    }

    var body: some View {
        // The box over the conversation's bottom, so the conversation shows through around it: the list leaves the box's
        // height as room at its bottom. Following, the conversation stays at its end; scrolled up, it keeps what was just
        // above the box just above it as the box grows (`ConversationListController.place`).
        history
            .background(GridBackground())
            // How far it's scrolled from its top, for the fade under the Mac's heading (`DetailHeading`).
            .preference(key: ScrolledFromTopKey.self, value: scrolledFromTop)
            // Its bindings while focus is in it.
            .keymapContext(.conversation)
            // The host's draft, under whichever device's box made it: the box joins it (`PromptDraft.follow`).
            .onChange(of: hostDraft.map { HostDraft(key: $0.key, text: $0.text) }) { _, host in
                draft.follow(session: host)
            }
            .onChange(of: hostDraft?.images) { _, images in attachments.follow(images) }
            // The keys' moves, from anywhere in the window while this conversation is in front.
            .onChange(of: actions.scrollRequest) { _, request in
                if let request, request.session == session, actions.isFront(inModal) { move(request.move) }
            }
        // Watching is driven by the selection in RootView, not by this view's lifecycle: on iPhone the split view
        // reports the detail as gone right after showing it (onDisappear, task cancellation), while it stays visible.
    }

    /// The conversation with the prompt box over its bottom: the AppKit or UIKit list, under the box, the box's height the
    /// room the list leaves at its bottom.
    private var history: some View {
        ConversationList(
            store: store, session: session, images: images, bottomInset: boxHeight, command: listCommand,
            matches: finder.matches, showsTail: !isSearch,
            queue: QueueRowActions(
                open: { open($0) }, change: { change($0) }, pending: { unsent.status(of: $0) })
        ) { report in
            switch report {
            case .position(let position): listMoved(position)
            case .scrolled(let y): listScrolled = y
            }
        }
        .onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: {
            areaHeight = $0
        }
        // On iOS, a tap on the history, or a drag from it that reaches the box, hides the on-screen keyboard (not with a
        // hardware keyboard), and a tap outside a message's selected text ends the selection.
        .releasesFocus(below: boxTop)
        // Until the snapshot comes, the spinner (or why the watch failed) in the column; while older history loads, a
        // spinner over the list's top.
        .overlay { snapshotWait }
        .overlay(alignment: .top) {
            switch listPosition?.history {
            case .loading?: earlierLoading
            case .none?, .available?, .failed?, nil: EmptyView()
            }
        }
        // What arrived is looked in too.
        .onChange(of: model?.displays.last?.id) { finder.messagesArrived() }
        // The focus's place is what the prompt box leaves of it.
        .overlay {
            Color.clear.focusArea(.conversation, isEnabled: !isSearch)
                .padding(.bottom, boxHeight ?? 0)
                .allowsHitTesting(false)
        }
        .overlay(alignment: .bottom) {
            box.onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                boxHeight = $0
            }
        }
        // Sending a message follows the conversation.
        .onChange(of: store.outbox(for: session).count) { old, new in
            if new > old { command(.follow) }
        }
    }

    private var scrolledFromTop: CGFloat { listScrolled }

    /// Whether the ↓ button shows: while the user reads away from the end.
    private var offersBottom: Bool { listPosition?.offersBottom ?? false }

    /// Until the snapshot comes, the spinner, centered in the column like the box (the conversation spans the whole
    /// area, whose center isn't the column's); a watch that failed has no snapshot coming: its reason instead.
    @ViewBuilder private var snapshotWait: some View {
        if model == nil {
            Group {
                if let failure = store.watchFailures[session] {
                    PitonBanner(failure, role: .danger, style: .row)
                } else {
                    PitonSpinner(.standalone, tone: .accent, label: "Loading")
                }
            }
            .inConversationColumn()
        }
    }

    /// Older history on its way: a spinner over the conversation's top, so it doesn't push the content.
    private var earlierLoading: some View {
        PitonSpinner(.inline, tone: .accent, label: "Loading earlier messages").padding(.top, theme.space.s)
            .inConversationColumn()
    }

    /// The ↓ button: to the end, following again.
    private func followAgain() {
        command(.follow)
    }

    private func command(_ event: ConversationPosition.Event) {
        listCommand = ConversationListCommand(event: event, count: (listCommand?.count ?? 0) + 1)
    }

    /// The list's mode changed: the ↓ button follows it, and the session keeps where it was left reading.
    private func listMoved(_ position: ConversationPosition) {
        listPosition = position
        guard !isSearch else { return }
        switch position.saving {
        case .unchanged: break
        case .following: store.readingSpots[session] = nil
        case .reading(let place):
            guard let view = model?.resumePoint?.view else { return }
            let saved = SavedSpot(view: view, spot: place)
            if store.readingSpots[session] != saved { store.readingSpots[session] = saved }
        }
    }

    /// A move the keys asked for, as the conversation's state takes it.
    private func move(_ request: ScrollRequest.Move) {
        let move: ConversationMove? =
            switch request {
            case .lines(let count):
                .by(points: CGFloat(count) * ScrollGlider.line(theme: theme, typography: typography))
            case .bottom: .bottom
            case .firstResponse: model?.entries.latestResponses.first.map(ConversationMove.reveal)
            case .lastResponse: model?.entries.latestResponses.last.map(ConversationMove.reveal)
            }
        guard let move else { return }
        command(.move(move))
    }

    /// The room between the conversation's entries.
    static let entrySpacing: CGFloat = 14

    private var box: some View {
        VStack(spacing: theme.space.s) {
            if !isSearch, let question = model?.state?.question {
                QuestionCard(
                    model: QuestionCardModel(
                        question, at: questionPlace, store: store, actions: actions,
                        boxIsEmpty: { [draft, attachments] in draft.text.isEmpty && attachments.isEmpty }),
                    question: question, room: questionRoom,
                    diffs: { try await store.fileReview(session, question: question.id) }
                )
                // Another question is another card: nothing typed or opened in one stays for the next.
                .id(question.id)
            }
            VStack(spacing: theme.space.s) {
                if !isSearch { FlagStrip(store: store, session: session) }
                if finder.isOpen { FindBar(model: finder) }
                footerContent
            }
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                promptHeight = $0
            }
            // Above the box and its flag, as far above it as the send button is inside it (`prompt.padding`): shown while the user
            // reads away from the end. On the box's own surface and outline, quieter than the conversation's buttons. An
            // overlay of the box, so it takes no room.
            .overlay(alignment: bottomButton.alignment) {
                if offersBottom, !isSearch {
                    let pad = theme.length("prompt.padding")
                    Button("Scroll to Bottom", systemImage: "arrow.down") { followAgain() }
                        .buttonStyle(PitonButton(prompt: .floatingIcon))
                        .pitonTooltip("Scroll to the bottom", tap: .containerTaps)
                        .offset(x: bottomButton.inset(pad), y: -(theme.length("prompt.control.height") + pad))
                        .transition(.opacity)
                }
            }
            .animation(.easeInOut(duration: 0.15), value: offersBottom)
        }
        // The last question answered: its keys go back to the box.
        .onChange(of: model?.state?.question == nil) { _, none in
            if none { actions.noQuestion(at: questionPlace) }
        }
        .padding(.horizontal, theme.space.l)
        // Lined up with the conversation's cards: the same column in the same area.
        .inConversationColumn()
        // Room below only. Nothing behind the box but the screen's canvas: the conversation shows through around it. A band
        // of its own never matched the canvas, its grid lines included, whatever its tint.
        .padding(.bottom, theme.space.s)
        .focusArea(.prompt, isEnabled: hasPrompt, outlined: false)
        .onGeometryChange(for: CGFloat.self) {
            $0.frame(in: .global).minY
        } action: {
            boxTop = $0
        }
    }

    @ViewBuilder private var footerContent: some View {
        switch footer {
        case .prompt:
            // Its own view, its inputs the session and its draft: this view redraws as the conversation scrolls (the
            // scroll state is its), and the box's text field was laid out again each time (`piton-bench --draft`).
            LiveBox(store: store, session: session, draft: draft, attachments: attachments)
        case .stopped(let stopped):
            StoppedBar(store: store, session: session, stopped: stopped)
        case .search:
            Color.clear.frame(height: 0)
        }
    }

    private var questionPlace: QuestionPlace { QuestionPlace(session: session, modal: inModal) }

    /// The room above the prompt box, with a gap over the card as under it; nil until it's measured.
    private var questionRoom: CGFloat? {
        guard let areaHeight, let promptHeight else { return nil }
        return max(areaHeight - promptHeight - 3 * theme.space.s, 0)
    }

    /// Where the ↓ button sits across the box, by the window's width, as the app's layout goes (`RemoteRoot`):
    /// compact (the iPhone, a narrow iPad window) centered, under the thumb; regular (the Mac, an iPad) in line with the
    /// send button.
    private var bottomButton: BottomButtonPlacement {
        #if os(iOS)
            switch width {
            case .compact?: .centered
            case .regular?, nil: .bySend
            @unknown default: .bySend
            }
        #else
            .bySend
        #endif
    }

    private enum BottomButtonPlacement {
        case centered
        case bySend

        var alignment: Alignment {
            switch self {
            case .centered: .top
            case .bySend: .topTrailing
            }
        }

        /// How far in from the box's trailing edge: the send button's inset, or none when centered.
        func inset(_ pad: CGFloat) -> CGFloat {
            switch self {
            case .centered: 0
            case .bySend: -pad
            }
        }
    }

    private var queue: QueueActions {
        QueueActions(store: store, actions: actions, session: session, draft: draft, attachments: attachments)
    }

    private var unsent: UnsentActions {
        UnsentActions(store: store, session: session, draft: draft, attachments: attachments)
    }

    private func open(_ message: QueuedMessage) { queue.open(message) }

    private func change(_ change: QueueChange) { queue.change(change) }
}

/// What a pending message's menu does with the prompt box (`PendingStatus`): Retry, Edit (taking it back into the box),
/// and Delete, for a message the host can't have.
@MainActor
private struct UnsentActions {
    let store: Store
    let session: SessionKey
    let draft: PromptDraft
    let attachments: DraftImages

    /// `message`'s status and menu. Edit only while the box holds nothing it would replace, and no queued message is
    /// open in it.
    func status(of message: PendingMessage) -> PendingStatus {
        let editing = store.models[session]?.state?.queue.messages.contains { $0.state == .editing } ?? false
        let empty = draft.text.isEmpty && attachments.isEmpty && !editing
        return PendingStatus.of(
            message, connected: store.link.isConnected, retry: { store.retry(message.id) },
            edit: empty ? { takeBack(message.message) } : nil, delete: { delete(message.message) })
    }

    /// An unsent message back into the box (Edit): its text, and its images, still in the box's draft (on the host, or
    /// waiting on this device). The box is empty: it's offered only then.
    private func takeBack(_ message: Store.Outgoing) {
        guard store.withdraw(message.id, for: .edit) != nil else { return }
        if message.draft != nil {
            attachments.follow(store.entry(session)?.draft?.images)
            attachments.restore()
        }
        draft.edit(message.text)
        let draft = draft
        Task { await draft.commit() }
    }

    /// Drops an unsent message and its images (Delete). A box sent with images left its text on the host, for the host
    /// to drop with the message: the box saves what it shows now (empty, or typed since), so the text doesn't come back.
    private func delete(_ message: Store.Outgoing) {
        guard store.withdraw(message.id, for: .delete) != nil, message.draft == draft.key else { return }
        let draft = draft
        Task { await draft.commit() }
    }
}

/// A live session's prompt box: its text and images, sending, the queued message open in it, and its model controls.
/// A view of its own, so what it reads is the session's state and its draft, never the conversation's scroll state: the
/// conversation's view redraws as it scrolls, and the box's text field, built again each time, laid out again
/// (`piton-bench --draft`). Its height still reaches the conversation, through the safe-area inset it sits in.
private struct LiveBox: View {
    let store: Store
    let session: SessionKey
    let draft: PromptDraft
    let attachments: DraftImages
    @Environment(ActionHandler.self) private var actions

    private var model: SessionModel? { store.models[session] }
    private var queue: QueueActions {
        QueueActions(store: store, actions: actions, session: session, draft: draft, attachments: attachments)
    }

    var body: some View {
        PromptBox(
            store: store, draft: draft, images: attachments,
            placeholder: isWorking ? "Steer or follow up…" : "Message",
            send: .live(
                working: isWorking, send: { mode, text in send(mode, text) },
                abort: { actions.run("Abort didn't run") { try await store.abort(session) } },
                editing: editing.map { message in
                    QueueEditing(lane: message.lane) { queue.change(.cancelEdit(draft: draft.key)) }
                },
                // The queued message closest to the box: the last one shown that can still change.
                editLast: model?.state?.queue.messages.last(where: \.changeable).map { message in
                    { queue.open(message) }
                })
        ) {
            // A live session's model is its state's: until that comes, nothing names it (no remembered name either: a
            // live session's choice isn't kept, so the project's default could name another model). A chat's session's
            // are its chat's: its own, or the followed default.
            ModelControls(
                store: store, source: .live(session), project: nil, choice: choice,
                current: model?.state.map { ($0.model, $0.thinkingLevel) },
                chat: store.chat(running: session).map { chat in
                    (.init(chat), { change { try await store.chooseChatModels(chat.chat, .default) } })
                }
            ) { pick in
                let choice = pick.choice
                let chat = store.chat(running: session)?.chat
                change {
                    if let chat {
                        try await store.chooseChatModels(chat, .own(choice))
                    } else {
                        try await store.choose(session, choice)
                    }
                }
            }
            // A chat's session follows its chat's gates: changed here, they're the chat's. Only a parent's chat has
            // them (the Assistant's and a project's drive no work of their own).
            if let chat = store.chat(running: session) {
                if let chatGates = chat.gates {
                    GatesControl(gates: chatGates) { gates in
                        actions.run("Gates didn't change") { try await store.setChatGates(chat.chat, gates) }
                    }
                }
            } else if let gates = store.entry(session)?.gates {
                GatesControl(gates: gates) { gates in
                    actions.run("Gates didn't change") { try await store.setGates(session, gates) }
                }
            }
        }
    }

    /// The queued message open in the prompt box, as the state shows it.
    private var editing: QueuedMessage? {
        model?.state?.queue.messages.first { $0.state == .editing }
    }

    private var isWorking: Bool {
        let live = store.entry(session)?.live
        switch model?.state?.status ?? live?.status ?? .idle {
        case .working, .needsInput: return true
        case .idle, .stopping: return false
        }
    }

    /// What the box's choice starts from: a chat's is whole, so changing a part keeps the others as they're shown.
    private var choice: ModelChoice {
        guard let chat = store.chat(running: session) else { return store.entry(session)?.choice ?? .defaults }
        return chat.models.choice(running: model?.state?.model, thinking: model?.state?.thinkingLevel)
    }

    /// A model, level, reviewer, profile, or a chat's default picked in the box: the daemon applies the whole choice (pi
    /// uses it from its next turn, and the state shows it), and a chat keeps it.
    private func change(_ request: @escaping @MainActor () async throws -> Void) {
        actions.run("Model didn't change", request)
    }

    private func send(_ mode: SendMode, _ text: String) {
        // A queued message open in the box is saved as edited, in its place and lane; the box gets back what it had.
        if editing != nil {
            let draft = draft
            let queue = queue
            actions.run("Edit wasn't saved") {
                await draft.commit()
                switch try await store.saveEdit(session, text: text, draft: draft.key) {
                case .edited(let box): queue.apply(.box(box))
                case .delivered: break
                }
            }
            return
        }
        // The store keeps it until the daemon confirms it, re-sending after a reconnect. The host drops the draft when
        // the message is sent; the box empties now, and saves that so it follows the host's copy again.
        // The images go with it: the host reads them from the draft when it sends, and drops them with it. Images still
        // on their way count too: the message goes after their uploads, in the store's queue.
        let images = attachments.attached.map(\.id) + attachments.waiting.map(\.id)
        store.send(session, text: text, mode: mode, draft: images.isEmpty ? nil : draft.key, images: images)
        attachments.cleared()
        attachments.sent()
        draft.sent()
        draft.edit("")
        // With images, the host drops the draft itself once it sent them; saving the emptied text now would delete
        // the draft, and its images with it, before the message reads them.
        guard images.isEmpty else { return }
        let draft = draft
        Task { await draft.commit() }
    }
}

/// Changes to a session's queue from its conversation (a queued message's menu) and its prompt box (Esc, ↑, Cancel):
/// opening one in the box, a change, and putting what the daemon answers in the box.
@MainActor
private struct QueueActions {
    let store: Store
    let actions: ActionHandler
    let session: SessionKey
    let draft: PromptDraft
    let attachments: DraftImages

    /// Opens a queued message in the prompt box: what the box had comes back when the edit ends. Text typed here and not
    /// saved yet is saved first, so it's what comes back.
    func open(_ message: QueuedMessage) {
        let key = draft.key
        actions.run(Self.failed) { [draft, store, session] in
            await draft.commit()
            apply(try await store.changeQueue(session, .edit(message.id, draft: key)))
        }
    }

    func change(_ change: QueueChange) {
        actions.run(Self.failed) { [store, session] in apply(try await store.changeQueue(session, change)) }
    }

    private static let failed = "Queue didn't change"

    /// A queue change's outcome: the box shows what the daemon put in it, or the refusal.
    func apply(_ outcome: QueueOutcome) {
        switch outcome {
        case .box(let host):
            draft.follow(session: host.map { HostDraft(key: $0.key, text: $0.text) })
            attachments.follow(host?.images)
        case .refused(_, let message):
            actions.reportFailure(Self.failed, message: message)
        case .done:
            break
        }
    }
}
