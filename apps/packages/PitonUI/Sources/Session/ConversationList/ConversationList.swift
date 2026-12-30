import PitonKit
import SwiftUI

/// The conversation history as an AppKit or UIKit list (`ConversationTable` on the Mac, `ConversationCollection` on
/// iOS) under one controller (`ConversationListController`): the session's rows, their heights kept per session
/// (`ConversationRowCache`), and who moves it (`ConversationPosition`). `SessionView` hosts it; the prompt box sits over
/// its bottom.
///
/// What it reports goes back through `report`: the ↓ button's state and the reading spot to keep (each time the mode
/// changes), how far it's scrolled from its top (the heading's fade).
struct ConversationList: View {
    let store: Store
    let session: SessionKey
    /// The session's images, kept while the store keeps the session.
    let images: ImageLibrary
    /// The room the prompt box covers at the bottom; nil until the box is measured.
    let bottomInset: CGFloat?
    /// The ↓ button and the keyboard's moves: each new value is handled once.
    let command: ConversationListCommand?
    /// What a search marks in it.
    let matches: RowMatches?
    /// Whether what follows the entries shows (`TailContent`): not where the conversation is only read.
    var showsTail = true
    /// The queue's and pending messages' actions, as the prompt box keeps them.
    let queue: QueueRowActions
    let report: (ConversationListReport) -> Void
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.conversationColumn) private var column
    @Environment(\.openInspector) private var openInspector
    @Environment(\.conversationRows) private var cache
    @Environment(ActionHandler.self) private var actions
    @Environment(ImageViewerModel.self) private var viewer: ImageViewerModel?

    var body: some View {
        ListHost(
            inputs: ListInputs(
                store: store, session: session, images: images, rows: rows,
                view: store.models[session]?.resumePoint?.view, hasMore: store.models[session]?.hasMore,
                style: RowStyle.cached(theme: theme, typography: typography), column: column,
                bottomInset: bottomInset, command: command, matches: matches, cache: cache ?? ConversationRowCache(),
                actions: actions, viewer: viewer, openInspector: openInspector, queue: queue, report: report))
    }

    /// The session's rows as the model and the store have them now.
    private var rows: [ConversationRow] {
        let model = store.models[session]
        guard showsTail else {
            return ConversationRow.rows(
                entries: model?.entries ?? [], turnCopies: model?.turnCopies ?? [:], tail: TailContent())
        }
        let pending = store.pending(for: session)
        let tail = TailContent(
            pending: pending, connected: store.link.isConnected, queue: model?.state?.queue.messages ?? [],
            queueMarkdown: model?.queuedMarkdown ?? [:],
            waiting: model?.state?.messages ?? [], run: model?.state?.run, compaction: model?.state?.compaction)
        return ConversationRow.rows(
            entries: model?.entries ?? [], turnCopies: model?.turnCopies ?? [:], tail: tail)
    }
}

/// What the conversation's owner asks of the list: each has its own number, so the same move twice is two moves.
struct ConversationListCommand: Equatable {
    enum Ask: Equatable {
        case position(ConversationPosition.Event)
        /// Opens or folds the lowest long message on screen.
        case toggleMessage
    }

    let ask: Ask
    let count: Int
}

/// What the list tells its owner.
enum ConversationListReport {
    /// The position's mode changed.
    case position(ConversationPosition)
    /// How far the list is scrolled from its top.
    case scrolled(CGFloat)
}

extension EnvironmentValues {
    /// The window's kept conversation rows; nil outside a window (a preview), where each list keeps its own.
    @Entry var conversationRows: ConversationRowCache?
}

/// What the SwiftUI side gives the list on each update.
private struct ListInputs {
    let store: Store
    let session: SessionKey
    let images: ImageLibrary
    let rows: [ConversationRow]
    let view: ViewID?
    let hasMore: Bool?
    let style: RowStyle
    let column: ConversationColumn
    let bottomInset: CGFloat?
    let command: ConversationListCommand?
    let matches: RowMatches?
    let cache: ConversationRowCache
    let actions: ActionHandler
    let viewer: ImageViewerModel?
    let openInspector: OpenInspector
    let queue: QueueRowActions
    let report: (ConversationListReport) -> Void

    /// Its texts' selections are quoted into a prompt box, which the window chooses.
    @MainActor var quoting: QuoteOffer {
        QuoteOffer(
            isOffered: { [weak actions] in actions?.canQuote ?? false }, quote: { [weak actions] in actions?.quote($0) }
        )
    }

    @MainActor var references: ReferenceOffer { actions.references(of: session) }
}

/// The list's side of the SwiftUI host: one controller per view, given the session, its rows, and the column as they
/// change.
@MainActor
private final class ListCoordinator {
    let list: ConversationListController
    private var shown: (session: SessionKey, view: ViewID?)?
    private var context: RowContext?
    private var command: Int?
    private var hasMore: Bool?
    private var store: Store?
    private var report: ((ConversationListReport) -> Void)?
    private var delivery = Delivery.direct

    /// How the list's reports reach the owner. A report made while SwiftUI updates the list (a command, a session to
    /// show, new rows) would change the owner's state during a view update, which SwiftUI drops: the ↓ button stayed
    /// after ↓ (#808). Those wait for the update's end and go out on the main queue's next turn; the rest (the user's
    /// scrolls) go out at once.
    private enum Delivery {
        case direct
        /// Inside `update`: the latest report of each kind so far.
        case holding(Held)
        /// After `update`, until the main queue's next turn: what it held. A newer report of a kind goes out at once and
        /// takes the held one's place.
        case waiting(Held)
    }

    /// The latest report of each kind: each says where the list is now, so only the latest matters.
    private struct Held {
        var position: ConversationPosition?
        var scrolled: CGFloat?

        static let none = Held()

        mutating func keep(_ report: ConversationListReport) {
            switch report {
            case .position(let position): self.position = position
            case .scrolled(let y): scrolled = y
            }
        }

        mutating func drop(_ report: ConversationListReport) {
            switch report {
            case .position: position = nil
            case .scrolled: scrolled = nil
            }
        }

        var reports: [ConversationListReport] {
            [position.map(ConversationListReport.position), scrolled.map(ConversationListReport.scrolled)]
                .compactMap { $0 }
        }
    }

    init(style: RowStyle, view: any ConversationListView) {
        list = ConversationListController(style: style, view: view)
        list.changed = { [weak self] position in self?.send(.position(position)) }
        list.scrolledFromTop = { [weak self] y in self?.send(.scrolled(y)) }
    }

    private func send(_ report: ConversationListReport) {
        switch delivery {
        case .direct:
            self.report?(report)
        case .holding(var held):
            held.keep(report)
            delivery = .holding(held)
        case .waiting(var held):
            held.drop(report)
            delivery = .waiting(held)
            self.report?(report)
        }
    }

    /// SwiftUI's update of the list: what it reports meanwhile reaches the owner after the update, through the owner's
    /// `report` as it is then.
    func update(_ inputs: ListInputs) {
        switch delivery {
        case .direct: delivery = .holding(.none)
        // An update before the last one's reports went out: they're held with this one's.
        case .holding(let held), .waiting(let held): delivery = .holding(held)
        }
        apply(inputs)
        guard case .holding(let held) = delivery else { return }
        guard !held.reports.isEmpty else {
            delivery = .direct
            return
        }
        delivery = .waiting(held)
        DispatchQueue.main.async { [weak self] in self?.deliverHeld() }
    }

    private func deliverHeld() {
        switch delivery {
        case .waiting(let held):
            delivery = .direct
            for report in held.reports { self.report?(report) }
        // Another update took them; it delivers them after it. Or they went out already.
        case .holding, .direct:
            break
        }
    }

    private func apply(_ inputs: ListInputs) {
        report = inputs.report
        store = inputs.store
        list.loadEarlier = { [weak self] in self?.loadEarlier(inputs.session) }
        list.restyle(inputs.style)
        list.place(column: inputs.column, bottomInset: inputs.bottomInset)
        if shown?.session != inputs.session || shown?.view != inputs.view {
            show(inputs)
        } else {
            refresh(inputs)
            list.update(rows: inputs.rows)
        }
        if inputs.hasMore != hasMore, let more = inputs.hasMore {
            hasMore = more
            list.handle(.hasEarlier(more))
        }
        if let command = inputs.command, command.count != self.command {
            self.command = command.count
            switch command.ask {
            case .position(let event): list.handle(event)
            case .toggleMessage: list.toggleMessage()
            }
        }
        // After its rows and a session's start: a result opens at its message.
        list.mark(inputs.matches)
    }

    /// The window's and the session's actions, as they are now.
    private func refresh(_ inputs: ListInputs) {
        context?.actions = inputs.actions
        context?.viewer = inputs.viewer
        context?.openInspector = inputs.openInspector
        context?.queue = inputs.queue
    }

    /// A session (or a new view of it) to show: its kept rows, at its saved reading spot or its end. Where it was left
    /// is the session's reading spot (`Store.readingSpots`), which the list keeps as its mode changes
    /// (`SessionView.listMoved`): the window makes this view anew for each selection, so nothing here outlives it.
    private func show(_ inputs: ListInputs) {
        shown = (inputs.session, inputs.view)
        hasMore = nil
        let rows = inputs.cache.rows(for: inputs.session, view: inputs.view) {
            RowContext(store: inputs.store, session: inputs.session, images: inputs.images)
        }
        context = rows.context
        refresh(inputs)
        let start: ConversationPosition.Start
        if let saved = inputs.store.readingSpots[inputs.session],
            let model = inputs.store.models[inputs.session],
            model.resumePoint != nil
        {
            start = .spot(saved, model.locate(saved))
        } else {
            start = .end
        }
        list.show(session: rows, rows: inputs.rows, start: start)
    }

    private func loadEarlier(_ session: SessionKey) {
        guard let store else { return }
        Task { @MainActor [weak self] in
            let load = await store.loadEarlier(session)
            guard let self else { return }
            list.handle(.loadedEarlier(load))
            if let saved = list.position.searching, let model = store.models[session] {
                list.handle(.located(model.locate(saved)))
            }
        }
    }
}

#if os(macOS)
    /// The Mac's list in SwiftUI: a `ConversationTable` under the coordinator's controller.
    private struct ListHost: NSViewRepresentable {
        let inputs: ListInputs

        func makeCoordinator() -> Coordinator { Coordinator(style: inputs.style) }

        func makeNSView(context: Context) -> ConversationScrollView {
            context.coordinator.table.scroll
        }

        func updateNSView(_ view: ConversationScrollView, context: Context) {
            view.quoting = inputs.quoting
            view.references = inputs.references
            context.coordinator.lists.update(inputs)
        }

        @MainActor
        final class Coordinator {
            let table = ConversationTable()
            let lists: ListCoordinator

            init(style: RowStyle) {
                lists = ListCoordinator(style: style, view: table)
            }
        }
    }
#else
    /// iOS's list in SwiftUI: a `ConversationCollection` under the coordinator's controller.
    private struct ListHost: UIViewRepresentable {
        let inputs: ListInputs

        func makeCoordinator() -> Coordinator { Coordinator(style: inputs.style) }

        func makeUIView(context: Context) -> ConversationCollectionView {
            context.coordinator.collection.view
        }

        func updateUIView(_ view: ConversationCollectionView, context: Context) {
            view.quoting = inputs.quoting
            view.references = inputs.references
            context.coordinator.lists.update(inputs)
        }

        @MainActor
        final class Coordinator {
            let collection = ConversationCollection()
            let lists: ListCoordinator

            init(style: RowStyle) {
                lists = ListCoordinator(style: style, view: collection)
            }
        }
    }
#endif
