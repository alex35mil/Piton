import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// What a row's parts do beyond showing: the window's actions, the session's, and each row's own state (what's expanded,
/// a full output fetched, a diff loaded). The list owns one per session view; a change to a row's state measures and draws
/// that row again (`changed`).
@MainActor
final class RowContext {
    let store: Store
    let session: SessionKey
    let images: ImageLibrary
    let highlighter: CodeHighlighter
    var actions: ActionHandler?
    var openInspector = OpenInspector.none
    /// The window's image viewer: a thumbnail opens it on its row of images (`ImageStrip`).
    var viewer: ImageViewerModel?
    /// The queue's and the pending messages' actions (`SessionView`'s): open one in the prompt box, change one, a pending
    /// message's status.
    var queue: QueueRowActions?
    /// The conversation's visible height, above the prompt box: an expanded tool run takes at most part of it. Set by the
    /// list wherever it changes (`ConversationTable.visibleHeightChanged`), before anything measures.
    private(set) var visibleHeight: CGFloat = 600
    /// The rows whose layout read the visible height: when it changes, these are measured again.
    private(set) var sizedByVisibleHeight: Set<RowID> = []
    /// A row's state changed: the list measures and draws it again.
    var changed: (@MainActor (RowID) -> Void)?

    /// What's expanded, by a part's key in its row.
    private(set) var expanded: Set<String> = []
    /// Diagrams showing their source, by row.
    private(set) var diagramSources: [RowID: Set<String>] = [:]
    /// A truncated call's full output, by call id.
    private(set) var fullOutput: [String: [ContentBlock]] = [:]
    /// An edit's diff, by call id and the status it was fetched at.
    private(set) var diffs: [String: (status: ToolStatus, loaded: DiffLoad)] = [:]
    /// How many times each row's own state changed: a layout made at another revision is out of date.
    private(set) var revisions: [RowID: Int] = [:]

    enum DiffLoad {
        case loading
        case rows([CodeRow])
        case failed(String)
    }

    init(store: Store, session: SessionKey, images: ImageLibrary) {
        self.store = store
        self.session = session
        self.images = images
        highlighter = CodeHighlighter(store)
    }

    func isExpanded(_ key: String) -> Bool { expanded.contains(key) }

    /// `row`'s room from the visible height (`share` of it), noting that its layout depends on it.
    func visibleRoom(_ share: CGFloat, row: RowID) -> CGFloat {
        sizedByVisibleHeight.insert(row)
        return visibleHeight * share
    }

    /// The visible height is now `height`: the rows sized by it, which are laid out anew (their revision moves on).
    func visibleHeightChanged(to height: CGFloat) -> Set<RowID> {
        guard height != visibleHeight else { return [] }
        visibleHeight = height
        let rows = sizedByVisibleHeight
        sizedByVisibleHeight = []
        for row in rows { revisions[row, default: 0] += 1 }
        return rows
    }

    func toggle(_ key: String, row: RowID) {
        if expanded.contains(key) { expanded.remove(key) } else { expanded.insert(key) }
        changed(row)
    }

    func expand(_ key: String, row: RowID) {
        guard !expanded.contains(key) else { return }
        expanded.insert(key)
        changed(row)
    }

    /// `row`'s own state changed: its revision moves on, and the list measures and draws it again.
    private func changed(_ row: RowID) {
        revisions[row, default: 0] += 1
        changed?(row)
    }

    /// A row's code blocks and diagrams.
    func embeds(_ row: RowID, style: RowStyle) -> MarkdownEmbeds {
        MarkdownEmbeds.blocks(
            theme: style.theme, typography: style.typography, highlighter: highlighter, openInspector: openInspector,
            showingSource: diagramSources[row] ?? []
        ) { [weak self] source, page in
            guard let self else { return }
            var shown = diagramSources[row] ?? []
            switch page {
            case .drawing: shown.remove(source)
            case .source: shown.insert(source)
            }
            diagramSources[row] = shown
            changed(row)
        }
    }

    func loadFullOutput(_ call: ToolItem, row: RowID) {
        actions?.run("Full output didn't load") { [weak self, store, session] in
            let result = try await store.toolOutput(session, callID: call.callID)
            self?.fullOutput[call.callID] = ContentBlock.blocks(of: result["content"] ?? result)
            self?.changed(row)
        }
    }

    /// An edit's diff: fetched when it first shows, and again when its call's status changes (until it finishes, it's
    /// against the file before the change).
    func diff(_ call: ToolItem, row: RowID) -> DiffLoad {
        if let kept = diffs[call.callID], kept.status == call.status { return kept.loaded }
        diffs[call.callID] = (call.status, .loading)
        Task { [weak self, store, session] in
            let loaded: DiffLoad
            do {
                loaded = .rows(CodeRow.diff(try await store.toolDiff(session, callID: call.callID).diff))
            } catch {
                loaded = .failed(String(describing: error))
            }
            guard let self, diffs[call.callID]?.status == call.status else { return }
            diffs[call.callID] = (call.status, loaded)
            changed(row)
        }
        return .loading
    }
}

/// The queue's actions, as `SessionView`'s prompt box keeps them: open a queued message in the box, change one, and a
/// pending message's status and menu.
@MainActor
struct QueueRowActions {
    let open: (QueuedMessage) -> Void
    let change: (QueueChange) -> Void
    let pending: (PendingMessage) -> PendingStatus
}
