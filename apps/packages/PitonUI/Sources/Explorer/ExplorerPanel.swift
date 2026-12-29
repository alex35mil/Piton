import PitonKit
import SwiftUI

/// The window's open explorer: a session's checkout (`Explorer`) with its keys. Opening a file
/// closes it; while the Inspector shows a file, bringing it back goes to that file (`OpenExplorer`).
///
/// Keys: ↑↓ move, → and ← open and close folders, ↩ opens a file or toggles a folder, ⇥ shows the other mode,
/// ⌃↑↓ (and ⌥⌘↑↓, as in the conversation) scroll the preview. Typing searches; while there's a query, → and ← are its
/// field's, and Esc clears it. Esc and ⌘W close the explorer, as every modal.
@MainActor
final class ExplorerPanelModel: OverlayKeys {
    let session: SessionKey
    let explorer: Explorer
    /// Its id in the window's modals: it takes keys only while it's the topmost.
    let modal = UUID()
    /// Scrolls the preview for the keys.
    let preview = KeyScroller()
    private let open: (InspectedFile) -> Void

    init(session: SessionKey, explorer: Explorer, open: @escaping (InspectedFile) -> Void) {
        self.session = session
        self.explorer = explorer
        self.open = open
    }

    /// Opens a file in the Inspector, or toggles a folder.
    func activate(_ row: Explorer.Row) {
        explorer.select(row.id)
        switch row.target {
        case .file(let path): open(InspectedFile(path: path, scope: .uncommitted, page: .text))
        case .change(let file, let stage): open(InspectedFile(path: file.path, scope: stage.scope, page: .diff))
        case nil: explorer.toggle(row.id)
        }
    }

    var chords: [KeyChord] {
        // Only what it takes now: on iOS a registered key never reaches the field, whatever `press` says.
        let own: [Key] = explorer.query.isEmpty ? [.left, .right] : [.escape]
        return ([.up, .down, .return, .tab] + own).map { KeyChord($0) } + Self.scrollUp + Self.scrollDown
    }

    private static let scrollUp = [KeyChord(.up, [.control]), KeyChord(.up, [.option, .command])]
    private static let scrollDown = [KeyChord(.down, [.control]), KeyChord(.down, [.option, .command])]

    func press(_ chord: KeyChord) -> Bool {
        switch chord {
        case KeyChord(.up): explorer.move(by: -1)
        case KeyChord(.down): explorer.move(by: 1)
        case KeyChord(.right), KeyChord(.left):
            guard explorer.query.isEmpty else { return false }
            if chord == KeyChord(.right) { explorer.openFolder() } else { explorer.closeFolder() }
        case KeyChord(.escape):
            guard !explorer.query.isEmpty else { return false }
            explorer.query = ""
        case KeyChord(.return): if let row = explorer.selected { activate(row) }
        case KeyChord(.tab): explorer.show(explorer.mode.other)
        case _ where Self.scrollUp.contains(chord): preview.scroll(lines: -AppAction.scrollStep)
        case _ where Self.scrollDown.contains(chord): preview.scroll(lines: AppAction.scrollStep)
        default: return false
        }
        return true
    }
}

/// The explorer on screen. Over the window (Mac, iPad): the tree beside a preview of the selected file; a click selects,
/// a double click opens the Inspector. On the iPhone, a sheet with the tree alone: a tap opens the Inspector.
struct ExplorerPanel: View {
    let model: ExplorerPanelModel
    let presentation: PanelPresentation
    let close: () -> Void
    @FocusState private var searchFocused: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    private var explorer: Explorer { model.explorer }

    var body: some View {
        switch presentation {
        case .floating:
            PitonPanel(surface: .overlay, size: Self.size(in:), close: close) { size in
                VStack(spacing: 0) {
                    header
                    HStack(spacing: 0) {
                        VStack(spacing: 0) {
                            search
                            tree
                        }
                        .frame(width: min(380, size.width * 0.34))
                        PitonDivider(axis: .vertical)
                        preview.frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
            }
            .modalDismissal(isPresented: true, id: model.modal, close: close)
        case .sheet:
            VStack(spacing: 0) {
                header
                search
                tree
            }
            .background(theme.color("overlay.background"))
            .modalDismissal(isPresented: true, id: model.modal, close: close)
        }
    }

    /// Most of the window: code wants the room.
    static func size(in area: CGSize) -> CGSize {
        CGSize(width: min(1500, area.width * 0.92), height: area.height * 0.88)
    }

    /// Laid out as the Inspector's bar: the modes' switch, lined up with the search field under it, the previewed file in
    /// the middle, and close.
    private var header: some View {
        PitonPanelHeader(inset: theme.space.l) {
            modeSwitch
                .frame(maxWidth: .infinity, alignment: .leading)
            switch presentation {
            case .floating:
                ZStack {
                    // A title's two lines, unseen: the row keeps its height when the selection has one line or none.
                    FileTitle(request: .text(path: "folder/file"))
                        .hidden()
                        .accessibilityHidden(true)
                    if let target = explorer.selected?.target { FileTitle(request: target.request) }
                }
                .layoutPriority(1)
            case .sheet: EmptyView()
            }
            Button("Close", systemImage: "xmark", action: close)
                .buttonStyle(PitonButton(.glyph, role: .quiet))
                .glyphEdge()
                .frame(maxWidth: .infinity, alignment: .trailing)
        }
    }

    private var modeSwitch: some View {
        let help = "Switch Files and Changes (\(KeyEquivalents.display(KeyChord(.tab))))"
        return PitonNestedSegmented(
            selection: Binding(get: { explorer.mode }, set: { explorer.show($0) }),
            options: [
                (.files, SegmentLabel(title: "Files", systemImage: "folder", help: help)),
                (.changes, SegmentLabel(title: "Changes", systemImage: "plusminus", help: help)),
            ])
    }

    // MARK: The search

    /// The search field over the tree. On the Mac it has the keyboard, so typing searches at once; on touch a tap gives
    /// it, and with it the on-screen keyboard.
    private var search: some View {
        @Bindable var explorer = explorer
        return VStack(spacing: 0) {
            PitonSearchField(
                placeholder: "Search by name or path", text: $explorer.query, focus: $searchFocused, equals: true
            )
            .autocorrectionDisabled()
            // On iOS the field sees these before the window's hidden shortcuts; the Mac's key monitor has them first.
            .onSubmit { if let row = explorer.selected, row.target != nil { model.activate(row) } }
            .tabNavigation { model.press($0) }
            .onKeyPress(.upArrow) { model.press(KeyChord(.up)) ? .handled : .ignored }
            .onKeyPress(.downArrow) { model.press(KeyChord(.down)) ? .handled : .ignored }
            .onKeyPress(.leftArrow) { model.press(KeyChord(.left)) ? .handled : .ignored }
            .onKeyPress(.rightArrow) { model.press(KeyChord(.right)) ? .handled : .ignored }
            .onKeyPress(.escape) {
                if !model.press(KeyChord(.escape)) { close() }
                return .handled
            }
            .padding(.horizontal, theme.space.l)
            .padding(.vertical, theme.space.m)
            PitonDivider(weight: .separator)
                .padding(.horizontal, theme.length("row.inset"))
        }
        .onAppear { takeKeyboard() }
    }

    /// Gives the field the keyboard, now and once more after this update: on appear it may not be in the window yet.
    private func takeKeyboard() {
        #if os(macOS)
            searchFocused = true
            Task { searchFocused = true }
        #endif
    }

    // MARK: The tree

    private var tree: some View {
        Group {
            switch explorer.listing {
            case .loading:
                PitonSpinner(.standalone, tone: .accent, label: "Loading files")
            case .failed(let message):
                PitonEmptyState("Couldn't read the checkout", systemImage: "exclamationmark.triangle", hint: message)
            case .listed(_, let truncated):
                if explorer.sections.isEmpty, explorer.isSearching {
                    PitonEmptyState("No matching files", systemImage: "magnifyingglass", size: .compact)
                } else if explorer.sections.isEmpty {
                    PitonEmptyState(
                        explorer.mode == .files ? "No files" : "No uncommitted changes", systemImage: "folder",
                        size: .compact)
                } else {
                    rows(truncated: truncated)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // Read when it opens, when the mode changes, and when it's brought over an open file.
        .task(id: explorer.mode) { await explorer.load() }
    }

    private func rows(truncated: Bool) -> some View {
        ScrollViewReader { proxy in
            ScrollView(.vertical) {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(explorer.sections, id: \.section) { section, rows in
                        if let title = Self.title(section) {
                            SectionLabel(title)
                                .padding(.horizontal, theme.space.l)
                                .padding(.top, theme.space.m)
                                .padding(.bottom, theme.space.xs)
                        }
                        ForEach(rows) { row in
                            self.row(row).id(row.id)
                        }
                    }
                    if truncated {
                        Text("Only the first files are listed: this checkout has too many.")
                            .font(typography.content(.caption))
                            .foregroundStyle(theme.dim)
                            .padding(theme.space.l)
                    }
                }
                .padding(.vertical, theme.length("row.inset"))
            }
            .onChange(of: explorer.selection) { _, id in
                if let id { proxy.scrollTo(id) }
            }
            // Back from the Inspector, or in the other mode: where it was.
            .onAppear {
                if let id = explorer.selection { proxy.scrollTo(id, anchor: .center) }
            }
            .id(explorer.mode)
        }
    }

    @ViewBuilder private func row(_ row: Explorer.Row) -> some View {
        let place = PickerTreePlace(depth: row.tree.depth, parent: row.tree.parent, kind: Self.kind(row.tree.kind))
        let toggle = {
            explorer.select(row.id)
            explorer.toggle(row.id)
        }
        let icon = row.id.folder ? "folder" : "doc.text"
        let selected = presentation == .floating && row.id == explorer.selection
        let shown = Group {
            if explorer.isSearching {
                Self.found(row, query: explorer.query, icon: icon, selected: selected)
            } else {
                PitonRow(row.tree.name, systemImage: icon, accessories: Self.accessories(row.mark), selected: selected)
                    .tree(place, toggle: toggle)
            }
        }
        switch presentation {
        case .floating:
            shown
                .onTapGesture {
                    explorer.select(row.id)
                    explorer.toggle(row.id)
                    takeKeyboard()
                }
                // Beside the click, not instead of it: waiting for a second one would delay every selection.
                .simultaneousGesture(
                    TapGesture(count: 2).onEnded { if row.target != nil { model.activate(row) } })
        case .sheet:
            shown.onTapGesture { model.activate(row) }
        }
    }

    private static func title(_ section: Explorer.Section) -> String? {
        switch section {
        case .files: nil
        case .changes(.unstaged): "Unstaged"
        case .changes(.staged): "Staged"
        }
    }

    private static func kind(_ kind: FileTreeRow.Kind) -> PickerTreePlace.Kind {
        switch kind {
        case .folder(let open): .branch(open: open)
        case .file: .leaf
        }
    }

    /// A file the search found: its name over its folder, the matched characters marked.
    private static func found(
        _ row: Explorer.Row, query: String, icon: String, selected: Bool
    ) -> some View {
        let path = row.tree.path
        let folder = path.lastIndex(of: "/").map { String(path[..<$0]) }
        let marks = FileSearch.highlights(query, path: path)
        func indices(_ offsets: [Int], in text: String) -> [String.Index] {
            offsets.map { text.index(text.startIndex, offsetBy: $0) }
        }
        return PitonRow(
            row.tree.name, subtitle: folder, systemImage: icon, accessories: accessories(row.mark), selected: selected,
            highlight: indices(marks.name, in: row.tree.name),
            subtitleHighlight: folder.map { indices(marks.folder, in: $0) } ?? []
        ) { EmptyView() }
    }

    private static func accessories(_ mark: Explorer.Mark?) -> [RowAccessory] {
        switch mark {
        case .status(.added): [.badge("A", .success)]
        case .status(.modified): [.badge("M", .info)]
        case .status(.deleted): [.badge("D", .danger)]
        case .status(.untracked): [.badge("U", .success)]
        case .status(.conflicted): [.badge("C", .warning)]
        case .folder: [.text("●")]
        case nil: []
        }
    }

    // MARK: The preview

    @ViewBuilder private var preview: some View {
        if let target = explorer.selected?.target {
            FileRows(session: model.session, request: target.request, preview: true) {
                PitonCode($1.rows(DiffFolding())).background(KeyScrollAnchor(scroller: model.preview))
            }
        } else {
            PitonEmptyState("Select a file to preview it", systemImage: "doc.text", size: .compact)
        }
    }
}
