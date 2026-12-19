import PitonKit
import SwiftUI

/// The conversation history as a native list (`ConversationTable` on the Mac): the session's rows, their heights kept
/// per session (`ConversationRowCache`), and who moves it (`ConversationPosition`). `SessionView` hosts it in place of
/// the SwiftUI conversation; the prompt box sits over its bottom as before.
///
/// What it reports goes back through `report`: the ↓ button's state and the reading spot to keep (each time the mode
/// changes), how far it's scrolled from its top (the heading's fade).
struct ConversationList: View {
    let store: Store
    let session: SessionKey
    /// The room the prompt box covers at the bottom.
    let bottomInset: CGFloat
    /// The ↓ button and the keyboard's moves: each new value is handled once.
    let command: ConversationListCommand?
    let report: (ConversationListReport) -> Void
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.conversationColumn) private var column
    @Environment(\.openInspector) private var openInspector
    @Environment(\.conversationRows) private var cache

    var body: some View {
        #if os(macOS)
            MacConversationList(
                store: store, session: session, rows: rows, view: store.models[session]?.resumePoint?.view,
                hasMore: store.models[session]?.hasMore, style: RowStyle.cached(theme: theme, typography: typography),
                column: column, bottomInset: bottomInset, command: command, cache: cache ?? ConversationRowCache(),
                openInspector: openInspector, report: report)
        #else
            EmptyView()
        #endif
    }

    /// The session's rows as the model and the store have them now.
    private var rows: [ConversationRow] {
        let model = store.models[session]
        let pending = store.pending(for: session)
        let tail = TailContent(
            pending: pending, queue: model?.state?.queue.messages ?? [], waiting: model?.state?.messages ?? [],
            run: model?.state?.run, compaction: model?.state?.compaction)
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

#if os(macOS)
    /// The Mac's list in SwiftUI: one `ConversationTable` per view, given the session, its rows, and the column as they
    /// change.
    private struct MacConversationList: NSViewRepresentable {
        let store: Store
        let session: SessionKey
        let rows: [ConversationRow]
        let view: ViewID?
        let hasMore: Bool?
        let style: RowStyle
        let column: ConversationColumn
        let bottomInset: CGFloat
        let command: ConversationListCommand?
        let cache: ConversationRowCache
        let openInspector: OpenInspector
        let report: (ConversationListReport) -> Void

        func makeCoordinator() -> Coordinator { Coordinator(style: style) }

        func makeNSView(context: Context) -> ConversationScrollView {
            context.coordinator.table.scroll
        }

        func updateNSView(_ view: ConversationScrollView, context: Context) {
            let coordinator = context.coordinator
            coordinator.update(self)
        }

        @MainActor
        final class Coordinator {
            let table: ConversationTable
            private var shown: (session: SessionKey, view: ViewID?)?
            private var command: Int?
            private var hasMore: Bool?
            private var store: Store?
            /// The diagrams showing their source, by row.
            private var sources: [RowID: Set<String>] = [:]
            private var report: ((ConversationListReport) -> Void)?
            private var openInspector = OpenInspector.none
            private var highlighter: CodeHighlighter?

            init(style: RowStyle) {
                table = ConversationTable(style: style)
                table.changed = { [weak self] position in self?.report?(.position(position)) }
                table.scrolledFromTop = { [weak self] y in self?.report?(.scrolled(y)) }
                table.embeds = { [weak self] id in
                    self?.embeds(id)
                        ?? MarkdownEmbeds(id: "markdown", sources: []) { _ in
                            (.native(make: { NSView() }, update: { _ in true }), 0)
                        }
                }
            }

            func update(_ list: MacConversationList) {
                report = list.report
                openInspector = list.openInspector
                if store !== list.store {
                    store = list.store
                    highlighter = CodeHighlighter(list.store)
                }
                table.loadEarlier = { [weak self] in self?.loadEarlier(list.session) }
                table.restyle(list.style)
                table.place(column: list.column, bottomInset: list.bottomInset)
                if shown?.session != list.session || shown?.view != list.view {
                    show(list)
                } else {
                    table.update(rows: list.rows)
                }
                if list.hasMore != hasMore, let more = list.hasMore {
                    hasMore = more
                    table.handle(.hasEarlier(more))
                }
                if let command = list.command, command.count != self.command {
                    self.command = command.count
                    table.handle(command.event)
                }
            }

            /// A session (or a new view of it) to show: its kept rows and place, its saved spot, or its end.
            private func show(_ list: MacConversationList) {
                // What the list leaves behind: its place, for a return.
                if let old = shown, let rows = shownRows(old.session, view: old.view, cache: list.cache) {
                    rows.following = table.position.keeps == .end
                    rows.place = rows.following ? nil : table.place()
                }
                shown = (list.session, list.view)
                hasMore = nil
                sources = [:]
                let rows = list.cache.rows(for: list.session, view: list.view)
                let start: ConversationPosition.Start
                if let place = rows.place, !rows.following {
                    start = .place(place)
                } else if let saved = list.store.readingSpots[list.session],
                    let model = list.store.models[list.session],
                    model.resumePoint != nil
                {
                    start = .spot(saved, model.locate(saved))
                } else {
                    start = .end
                }
                table.show(session: rows, rows: list.rows, start: start)
            }

            private func shownRows(_ session: SessionKey, view: ViewID?, cache: ConversationRowCache) -> SessionRows? {
                cache.rows(for: session, view: view)
            }

            private func loadEarlier(_ session: SessionKey) {
                guard let store else { return }
                Task { @MainActor [weak self] in
                    let load = await store.loadEarlier(session)
                    guard let self else { return }
                    table.handle(.loadedEarlier(load))
                    if let saved = table.position.searching, let model = store.models[session] {
                        table.handle(.located(model.locate(saved)))
                    }
                }
            }

            /// A row's code blocks and diagrams: a diagram switched to its source is that row's, and its height changes.
            private func embeds(_ id: RowID) -> MarkdownEmbeds {
                guard let highlighter, let style = Optional(table.currentStyle) else {
                    return MarkdownEmbeds(id: "markdown", sources: []) { _ in
                        (.native(make: { NSView() }, update: { _ in true }), 0)
                    }
                }
                return MarkdownEmbeds.blocks(
                    theme: style.theme, typography: style.typography, highlighter: highlighter,
                    openInspector: openInspector, showingSource: sources[id] ?? []
                ) { [weak self] source, page in
                    guard let self else { return }
                    var shown = sources[id] ?? []
                    switch page {
                    case .drawing: shown.remove(source)
                    case .source: shown.insert(source)
                    }
                    sources[id] = shown
                    table.remeasure(id)
                }
            }
        }
    }
#endif
