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
                bottomInset: bottomInset, command: command, cache: cache ?? ConversationRowCache(),
                actions: actions, viewer: viewer, openInspector: openInspector, queue: queue, report: report))
    }

    /// The session's rows as the model and the store have them now.
    private var rows: [ConversationRow] {
        let model = store.models[session]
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
    let event: ConversationPosition.Event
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
    let cache: ConversationRowCache
    let actions: ActionHandler
    let viewer: ImageViewerModel?
    let openInspector: OpenInspector
    let queue: QueueRowActions
    let report: (ConversationListReport) -> Void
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

    init(style: RowStyle, view: any ConversationListView) {
        list = ConversationListController(style: style, view: view)
        list.changed = { [weak self] position in self?.report?(.position(position)) }
        list.scrolledFromTop = { [weak self] y in self?.report?(.scrolled(y)) }
    }

    func update(_ inputs: ListInputs) {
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
            list.handle(command.event)
        }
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

        func makeUIView(context: Context) -> UICollectionView {
            context.coordinator.collection.view
        }

        func updateUIView(_ view: UICollectionView, context: Context) {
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
