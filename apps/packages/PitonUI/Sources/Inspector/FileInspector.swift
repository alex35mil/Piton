import PitonKit
import SwiftUI

/// A file of the session's checkout in the Inspector: its text, or its diff inline or side by side. The page is the
/// Inspector's (`InspectedFile`) and the diff's layout the window's (`ActionHandler.diffLayout`), so the bar's switch, with
/// the layouts' inside its Diff, and the keys (Toggle File and Diff ⇥, Toggle Diff Layout ⇧⇥) change the same things; so is how much of each diff
/// shows (`diffFoldings`). Its
/// text's copy (⌘C) is the whole file, once it's read; a diff copies only what's selected.
struct FileInspector: View {
    let session: SessionKey
    let file: InspectedFile
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.windowWidth) private var windowWidth

    /// Whether a diff's two sides fit: the Inspector is as wide as the window.
    private var sidesFit: Bool {
        PitonSideBySideCode.fits(
            in: windowWidth, style: CodeStyle.cached(theme: theme, typography: typography, size: .footnote))
    }

    var body: some View {
        InspectorFrame(actions: .file) {
            // Brings the explorer over it, to go to another file.
            Button(browse.title, systemImage: "chart.bar.horizontal.page") { actions.perform(browse) }
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .pitonTooltip(tooltip(browse.title, browse))
        } center: {
            FileTitle(request: file.request)
        } trailing: {
            contextSteps
            pageSwitch
        } content: {
            FileRows(session: session, request: file.request, preview: false, read: read) { request, shown in
                let rows = shown.rows(actions.diffFoldings[request] ?? DiffFolding())
                let open = { (fold: Int) in actions.diffFoldings[request, default: DiffFolding()].open(fold) }
                Group {
                    switch (request, actions.diffLayout) {
                    case (.text, _): PitonCode(rows, height: .page)
                    case (.diff, .inline): PitonCode(rows, height: .page, openFold: open)
                    case (.diff, .sideBySide): PitonSideBySideCode(rows, openFold: open)
                    }
                }
                .background(KeyScrollAnchor(scroller: actions.inspectorScroller))
            }
        }
        .onChange(of: sidesFit, initial: true) { _, fits in actions.sidesFit = fits }
    }

    private func read(_ shown: FileShown) {
        switch shown {
        case .diff(let diff, _): actions.inspectedDiff = diff
        case .text(let rows):
            // Joining a large file's lines takes a while: off the main thread, for the copy that may come.
            let request = file.request
            Task {
                let text = await Task.detached { CodeRow.text(rows) }.value
                // Another file may show by now.
                if actions.inspector?.file?.request == request { actions.inspectedText = text }
            }
        }
    }

    /// More or fewer unchanged lines around a diff's changes. Not on the iPhone, whose bar has no room: a tap on a fold
    /// opens it there, as everywhere.
    @ViewBuilder private var contextSteps: some View {
        if file.page == .diff, ClientDevice.current != .iphone, actions.inspectedDiff != nil {
            step(.showLessContext, "arrow.down.and.line.horizontal.and.arrow.up")
            step(.showMoreContext, "arrow.up.and.line.horizontal.and.arrow.down")
        }
    }

    private func step(_ action: AppAction, _ symbol: String) -> some View {
        Button(action.title, systemImage: symbol) { actions.perform(action) }
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .pitonTooltip(tooltip(action.title, action))
            .disabled(!actions.canRun(action))
    }

    /// File or Diff; on the Mac and the iPad the chosen Diff holds its layouts' switch.
    private var pageSwitch: some View {
        let page = tooltip("Switch File and Diff", .toggleFileView)
        let layout = tooltip("Switch Layout", .toggleDiffLayout)
        return PitonNestedSegmented(
            selection: Binding(get: { file.page }, set: { actions.inspector = actions.inspector?.showing($0) }),
            options: [
                (.text, SegmentLabel(title: "File", systemImage: "text.rectangle", help: page)),
                (.diff, SegmentLabel(title: "Diff", systemImage: Self.symbol(actions.diffLayout), help: page)),
            ],
            nested: .diff,
            inner: Binding(get: { actions.diffLayout }, set: { actions.diffLayout = $0 }),
            innerOptions: actions.layoutSwitches
                ? [DiffLayout.sideBySide, .inline].map {
                    ($0, SegmentLabel(title: Self.title($0), systemImage: Self.symbol($0), help: layout))
                } : [])
    }

    private static func title(_ layout: DiffLayout) -> String {
        switch layout {
        case .sideBySide: "Side by Side"
        case .inline: "Inline"
        }
    }

    private static func symbol(_ layout: DiffLayout) -> String {
        switch layout {
        case .sideBySide: "rectangle.split.2x1.fill"
        case .inline: "rectangle.split.1x2.fill"
        }
    }

    /// The explorer's mode it was opened from.
    private var browse: AppAction {
        switch file.scope {
        case .uncommitted: .openFiles
        case .unstaged, .staged: .openChanges
        }
    }

    /// A control's tooltip: its title, and the key that does it.
    private func tooltip(_ title: String, _ action: AppAction) -> String {
        let chord = actions.keymap.menuChord(for: action, on: actions.path)
        return chord.map { "\(title) (\(KeyEquivalents.display($0)))" } ?? title
    }
}

/// What a bar says of the file under it (the Inspector's, the explorer's preview): its name over its folder and, for a
/// diff of only some of its changes, which. A diff of them all says nothing: beside a name, "Uncommitted" reads as the
/// file's state, which a clean file's isn't.
struct FileTitle: View {
    let request: FileRequest
    @Environment(\.theme) private var theme

    var body: some View {
        let (path, changes) = parts
        let folder = path.lastIndex(of: "/").map { String(path[..<$0]) }
        let detail = [folder, changes].compactMap { $0 }.joined(separator: " · ")
        VStack(spacing: 1) {
            Text(path.split(separator: "/").last.map(String.init) ?? path)
                .font(theme.typography.content(.callout).weight(.semibold))
                .foregroundStyle(theme.text)
                .lineLimit(1)
                .truncationMode(.middle)
            if !detail.isEmpty {
                // Cut at its start: the nearest folders say the most.
                Text(detail)
                    .font(theme.typography.data(.caption))
                    .foregroundStyle(theme.dim)
                    .lineLimit(1)
                    .truncationMode(.head)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(path)
    }

    private var parts: (path: String, changes: String?) {
        switch request {
        case .text(let path): (path, nil)
        case .diff(let path, .uncommitted): (path, nil)
        case .diff(let path, .unstaged): (path, "Unstaged")
        case .diff(let path, .staged): (path, "Staged")
        }
    }
}

/// What a read of a file gave: its lines, or its diff.
enum FileShown {
    case text([CodeRow])
    /// `more`: the rows a preview left out.
    case diff(CodeDiff, more: Int)

    func rows(_ folding: DiffFolding) -> [CodeRow] {
        switch self {
        case .text(let rows): rows
        case .diff(let diff, let more): CodeRow.change(diff, more: more, folding: folding)
        }
    }
}

/// Reads a file's text or its diff, and draws the rows with `content`: the explorer's preview and the Inspector. A
/// preview follows the selection: it waits a moment before reading, so holding an arrow key reads only where it stops,
/// and what it showed stays until the next file is there, unless that takes long.
struct FileRows<Content: View>: View {
    let session: SessionKey
    let request: FileRequest
    let preview: Bool
    /// Told what was read.
    var read: (FileShown) -> Void = { _ in }
    /// Draws what answers the request it's given: the last one's until the next one's are there. Each request's are a view
    /// of their own, so each starts at its top.
    @ViewBuilder let content: (FileRequest, FileShown) -> Content
    @Environment(ActionHandler.self) private var actions
    @State private var loaded = Loaded.waiting

    private enum Loaded {
        /// Nothing yet, and not for long enough to say so.
        case waiting
        case loading
        case shown(FileShown, of: FileRequest)
        /// A file with no text.
        case empty
        /// A diff with no changed lines.
        case unchanged(DiffScope)
        case unavailable(FileUnavailable)
        case failed(String)
    }

    var body: some View {
        Group {
            switch loaded {
            case .waiting: Color.clear
            case .loading: PitonSpinner(.standalone, tone: .accent, label: "Loading file")
            case .shown(let shown, let request): content(request, shown).id(request)
            case .empty: PitonEmptyState("Empty file", systemImage: "doc", size: .compact)
            case .unchanged(.uncommitted):
                PitonEmptyState(
                    "File is clean", systemImage: "checkmark.circle",
                    hint: "Its text is the same as in the last commit.",
                    size: .compact)
            case .unchanged(.unstaged), .unchanged(.staged):
                // Listed as changed all the same: its mode or its line endings.
                PitonEmptyState("No changed lines", systemImage: "doc", size: .compact)
            case .unavailable(let reason):
                PitonEmptyState(title(reason), systemImage: "doc.questionmark", size: .compact)
            case .failed(let message):
                PitonEmptyState("Couldn't read the file", systemImage: "exclamationmark.triangle", hint: message)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: request) { await load() }
    }

    private func load() async {
        if preview { try? await Task.sleep(for: .milliseconds(50)) }
        guard !Task.isCancelled else { return }
        let slow = Task {
            try await Task.sleep(for: .milliseconds(250))
            try Task.checkCancellation()
            loaded = .loading
        }
        // The timer goes with this load: a read left behind may answer long after the next file shows.
        let fetched = await withTaskCancellationHandler {
            await fetch()
        } onCancel: {
            slow.cancel()
        }
        slow.cancel()
        guard !Task.isCancelled else { return }
        loaded = fetched
        if case .shown(let shown, _) = fetched { read(shown) }
    }

    private func fetch() async -> Loaded {
        do {
            switch request {
            case .text(let path):
                switch try await actions.store.file(session, path: path, preview: preview) {
                case .text(let code, let more):
                    return code.lines.isEmpty ? .empty : .shown(.text(CodeRow.file(code, more: more)), of: request)
                case .unavailable(let reason): return .unavailable(reason)
                }
            case .diff(let path, let scope):
                switch try await actions.store.changeDiff(session, path: path, scope: scope, preview: preview) {
                case .text(let diff, let more):
                    // It opens within a few lines of its first change, so a preview has it.
                    return diff.hasChanges ? .shown(.diff(diff, more: more), of: request) : .unchanged(scope)
                case .unavailable(let reason): return .unavailable(reason)
                }
            }
        } catch {
            return .failed(String(describing: error))
        }
    }

    private func title(_ reason: FileUnavailable) -> String {
        switch reason {
        case .binary: "Binary file"
        case .tooLarge: preview ? "Too large to preview" : "Too large to show"
        case .missing: "This file is gone"
        case .outside: "This path leads out of the checkout"
        case .unreadable: "Not a readable file"
        }
    }
}
