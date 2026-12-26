import Foundation
import Observation

/// The explorer over one session's checkout: all of its files, or its unstaged and staged changes, each as a tree with
/// one selected row. Each mode keeps its selection and open folders while the other shows. A search (`query`) lists the
/// files that match it instead, best first. It reads the checkout when asked (`load`), and never by itself.
@MainActor
@Observable
public final class Explorer {
    public enum Mode: Sendable, Hashable, CaseIterable {
        case files, changes

        public var other: Mode {
            switch self {
            case .files: .changes
            case .changes: .files
            }
        }

        var sections: [Section] {
            switch self {
            case .files: [.files]
            case .changes: ChangeStage.allCases.map(Section.changes)
            }
        }
    }

    /// One tree of a mode.
    public enum Section: Sendable, Hashable {
        case files
        case changes(ChangeStage)

        /// Whether its folders start open: a checkout's are many, its changed ones few.
        var startsOpen: Bool {
            switch self {
            case .files: false
            case .changes: true
            }
        }
    }

    public struct Row: Sendable, Hashable, Identifiable {
        /// A path can be a deleted file and a new folder at once.
        public struct ID: Sendable, Hashable {
            public let section: Section
            public let path: String
            public let folder: Bool
        }

        public let id: ID
        public let tree: FileTreeRow
        /// What opening it shows; nil for a folder.
        public let target: Target?
        public let mark: Mark?
    }

    /// What a row says of its changes.
    public enum Mark: Sendable, Hashable {
        /// A file's status: in the files, against the last commit; in the changes, its list's.
        case status(ChangedFile.Status)
        /// A closed folder with changed files in it.
        case folder
    }

    /// What a file's row shows, in the preview and the Inspector.
    public enum Target: Sendable, Hashable {
        case file(path: String)
        case change(ChangedFile, ChangeStage)

        /// What its preview reads.
        public var request: FileRequest {
            switch self {
            case .file(let path): .text(path: path)
            case .change(let file, let stage): .diff(path: file.path, stage.scope)
            }
        }
    }

    public enum Listing: Sendable, Equatable {
        case loading
        case failed(String)
        /// `root` is the checkout's top folder.
        case listed(root: String, truncated: Bool)
    }

    /// Where it reads the checkout from.
    public struct Source: Sendable {
        let files: @Sendable () async throws -> CheckoutFiles
        let changes: @Sendable () async throws -> CheckoutChanges

        public init(
            files: @escaping @Sendable () async throws -> CheckoutFiles,
            changes: @escaping @Sendable () async throws -> CheckoutChanges
        ) {
            self.files = files
            self.changes = changes
        }
    }

    /// One section's tree, with its changed files by path (none for the files).
    private struct Tree: Sendable {
        let tree: FileTree
        /// Its files, in the core's order.
        let list: [String]
        let paths: Set<String>
        let changes: [String: ChangedFile]
    }

    public private(set) var mode: Mode
    private var listings: [Mode: Listing] = [:]
    private var selections: [Mode: Row.ID] = [:]
    /// The rows shown, by section.
    private var shown: [Section: [Row]] = [:]
    @ObservationIgnored private var trees: [Section: Tree] = [:]
    /// The folders the user opened or closed, away from how their section starts.
    @ObservationIgnored private var toggled: [Section: Set<String>] = [:]
    /// The file each mode goes to once it's read (`reveal`).
    @ObservationIgnored private var revealing: [Mode: InspectedFile] = [:]
    /// The files' statuses against the last commit, and the folders they're in.
    @ObservationIgnored private var statuses: [String: ChangedFile.Status] = [:]
    @ObservationIgnored private var changedFolders: Set<String> = []
    /// What the search found, by section; nil without one, and until the first is done.
    private var found: [Section: [Row]]?
    /// The search under way.
    @ObservationIgnored private(set) var searching: Task<Void, Never>?
    @ObservationIgnored private let source: Source

    /// The search, by name or path, in any mode: its words, each as `FuzzyMatch` matches them. Changing it selects the
    /// best match; clearing it goes back to the tree, at the file that was selected.
    public var query = "" {
        didSet { if query != oldValue { search(selectingBest: true) } }
    }

    /// The most files a search lists.
    private nonisolated static let maxFound = 200
    /// The most files a search ranks: a letter or two match most of a large checkout, and ranking them all would lag
    /// behind the typing.
    private nonisolated static let maxRanked = 3_000

    public init(mode: Mode, source: Source) {
        self.mode = mode
        self.source = source
    }

    public var listing: Listing { listings[mode] ?? .loading }

    /// Whether the rows are a search's.
    public var isSearching: Bool { found != nil }

    /// The mode's sections that have rows, in order.
    public var sections: [(section: Section, rows: [Row])] {
        let shown = found ?? shown
        return mode.sections.compactMap { section in
            guard let rows = shown[section], !rows.isEmpty else { return nil }
            return (section, rows)
        }
    }

    private var rows: [Row] { sections.flatMap(\.rows) }

    public var selection: Row.ID? { selections[mode] }

    public var selected: Row? { rows.first { $0.id == selection } }

    public func show(_ mode: Mode) {
        guard mode != self.mode else { return }
        self.mode = mode
        search(selectingBest: false)
    }

    /// Selects `file` in both modes, its folders opened: in what's shown now, and again once each is next read. In the
    /// changes, in the list its diff is of when it's there. A mode without it keeps its selection. Ends a search.
    public func reveal(_ file: InspectedFile) {
        query = ""
        for mode in Mode.allCases {
            land(on: file, in: mode)
            revealing[mode] = file
        }
    }

    private func land(on file: InspectedFile, in mode: Mode) {
        let sections = mode.sections.filter { trees[$0]?.paths.contains(file.path) == true }
        let own = sections.first { section in
            switch section {
            case .files: true
            case .changes(let stage): stage.scope == file.scope
            }
        }
        guard let section = own ?? sections.first else { return }
        openFolders(of: file.path, in: section)
        selections[mode] = Row.ID(section: section, path: file.path, folder: false)
    }

    private func openFolders(of path: String, in section: Section) {
        for folder in Self.folders(of: path) {
            let isOpen = toggled[section, default: []].contains(folder) != section.startsOpen
            if !isOpen { toggled[section, default: []].formSymmetricDifference([folder]) }
        }
        layOut(section)
    }

    /// The folders `path` is in, outermost first.
    private nonisolated static func folders(of path: String) -> [String] {
        path.indices.filter { path[$0] == "/" }.map { String(path[..<$0]) }
    }

    /// Reads the mode shown. What it showed stays until the answer; a cancelled read changes nothing.
    public func load() async {
        let mode = mode
        let listing: Listing
        var read: [Section: Tree] = [:]
        // The files don't wait for their statuses, which take Git longer, nor fail without them.
        let source = source
        async let changed: CheckoutChanges? = mode == .files ? try? source.changes() : nil
        do {
            switch mode {
            case .files:
                let files = try await source.files()
                read[.files] = await Self.tree(files.files.map { ($0, nil) })
                listing = .listed(root: files.root, truncated: files.truncated)
            case .changes:
                let changes = try await source.changes()
                read[.changes(.unstaged)] = await Self.tree(changes.unstaged.map { ($0.path, $0) })
                read[.changes(.staged)] = await Self.tree(changes.staged.map { ($0.path, $0) })
                listing = .listed(root: changes.root, truncated: changes.truncated)
            }
        } catch {
            guard !Task.isCancelled else { return }
            listings[mode] = .failed(String(describing: error))
            return
        }
        guard !Task.isCancelled else { return }
        for section in mode.sections {
            trees[section] = read[section]
            layOut(section)
        }
        listings[mode] = listing
        if let file = revealing.removeValue(forKey: mode) { land(on: file, in: mode) }
        // The first file, unless what was selected is still there.
        let rows = mode.sections.flatMap { shown[$0] ?? [] }
        if !rows.contains(where: { $0.id == selections[mode] }) {
            selections[mode] = (rows.first { $0.target != nil } ?? rows.first)?.id
        }
        search(selectingBest: false)
        if let changed = await changed, !Task.isCancelled {
            mark(changed)
            search(selectingBest: false)
        }
    }

    /// Marks the files with their changes against the last commit, staged or not. A deleted file isn't listed.
    private func mark(_ changes: CheckoutChanges) {
        let staged = Dictionary(changes.staged.map { ($0.path, $0.status) }, uniquingKeysWith: { a, _ in a })
        statuses = staged
        for file in changes.unstaged {
            statuses[file.path] =
                switch (staged[file.path], file.status) {
                // New since the commit, edited again or not.
                case (.added?, .modified): .added
                // Taken out of the index, and there all the same.
                case (.deleted?, .untracked): .modified
                case (_, let status): status
                }
        }
        statuses = statuses.filter { $0.value != .deleted }
        changedFolders = Set(statuses.keys.flatMap(Self.folders))
        layOut(.files)
    }

    /// Off the main actor: a checkout can have tens of thousands of files.
    private nonisolated static func tree(_ files: [(path: String, change: ChangedFile?)]) async -> Tree {
        await Task.detached {
            Tree(
                tree: FileTree(files.map(\.path)), list: files.map(\.path), paths: Set(files.map(\.path)),
                changes: Dictionary(
                    files.compactMap { file in file.change.map { (file.path, $0) } }, uniquingKeysWith: { a, _ in a }))
        }.value
    }

    private func layOut(_ section: Section) {
        guard let tree = trees[section] else { return }
        let toggled = toggled[section] ?? []
        let rows = tree.tree.rows { toggled.contains($0) != section.startsOpen }
        shown[section] = rows.map { self.row($0, in: section, of: tree) }
    }

    private func row(_ row: FileTreeRow, in section: Section, of tree: Tree) -> Row {
        let (target, mark): (Target?, Mark?) =
            switch (row.kind, section) {
            case (.folder(open: false), .files): (nil, changedFolders.contains(row.path) ? .folder : nil)
            case (.folder(open: true), .files), (.folder, .changes): (nil, nil)
            case (.file, .files): (.file(path: row.path), statuses[row.path].map(Mark.status))
            case (.file, .changes(let stage)):
                (tree.changes[row.path].map { .change($0, stage) }, tree.changes[row.path].map { .status($0.status) })
            }
        let folder =
            switch row.kind {
            case .folder: true
            case .file: false
            }
        return Row(
            id: Row.ID(section: section, path: row.path, folder: folder), tree: row, target: target, mark: mark)
    }

    // MARK: Search

    /// Lists what matches the query in the mode shown, off the main actor; what it listed stays until then. Without a
    /// query, back to the tree.
    private func search(selectingBest: Bool) {
        searching?.cancel()
        searching = nil
        let query = query
        guard query.contains(where: { !$0.isWhitespace }) else {
            guard found != nil else { return }
            found = nil
            if let selection, !selection.folder { openFolders(of: selection.path, in: selection.section) }
            return
        }
        let lists = mode.sections.compactMap { section in trees[section].map { (section, $0.list) } }
        let mode = mode
        searching = Task.detached { [weak self] in
            var matches: [(Section, [String])] = []
            for (section, list) in lists {
                guard let ranked = Self.rank(list, query: query) else { return }
                matches.append((section, ranked))
            }
            await self?.list(matches, in: mode, selectingBest: selectingBest)
        }
    }

    private func list(_ matches: [(Section, [String])], in mode: Mode, selectingBest: Bool) {
        // Another search, or none, took over while this one ran.
        guard !Task.isCancelled else { return }
        var found: [Section: [Row]] = [:]
        for (section, paths) in matches {
            guard let tree = trees[section] else { continue }
            found[section] = paths.map { path in
                let name = path.split(separator: "/").last.map(String.init) ?? path
                return row(
                    FileTreeRow(name: name, path: path, depth: 0, parent: nil, kind: .file), in: section, of: tree)
            }
        }
        self.found = found
        let rows = mode.sections.flatMap { found[$0] ?? [] }
        if selectingBest || !rows.contains(where: { $0.id == selections[mode] }), let best = rows.first {
            select(best.id)
        }
    }

    /// The paths that match `query`, best first; nil when cancelled. A word counts most in the file's name. Of more than
    /// it ranks, those with the words whole in their names come first.
    nonisolated static func rank(_ paths: [String], query: String) -> [String]? {
        let words = query.lowercased().split(whereSeparator: \.isWhitespace).map { Array($0.utf8) }
        let whole = query.lowercased().split(whereSeparator: \.isWhitespace)
        var named: [String] = []
        var others: [String] = []
        for path in paths {
            if named.count == maxRanked { break }
            if Task.isCancelled { return nil }
            // Most paths lack the words' letters in order: a cheap look leaves the ranking few.
            let lowercased = path.lowercased()
            let text = lowercased.utf8
            let matches = words.allSatisfy { word in
                var next = word.startIndex
                for byte in text where next < word.endIndex && byte == word[next] { next += 1 }
                return next == word.endIndex
            }
            guard matches else { continue }
            let name = lowercased[
                (lowercased.lastIndex(of: "/").map(lowercased.index(after:)) ?? lowercased.startIndex)...]
            if whole.allSatisfy({ name.contains($0) }) {
                named.append(path)
            } else if others.count < maxRanked {
                others.append(path)
            }
        }
        let ranked = FuzzyMatch.rank(
            Array((named + others).prefix(maxRanked)), query: query,
            title: { $0.split(separator: "/").last.map(String.init) ?? $0 },
            keywords: { [$0] })
        return Task.isCancelled ? nil : Array(ranked.prefix(maxFound))
    }

    /// Where `query` matched `path`: the characters of its name, and of the folder it's in.
    public nonisolated static func highlights(_ query: String, path: String) -> (name: [Int], folder: [Int]) {
        let folder = path.lastIndex(of: "/").map { path.distance(from: path.startIndex, to: $0) }
        let start = folder.map { $0 + 1 } ?? 0
        guard let match = FuzzyMatch(query, title: String(path.dropFirst(start)), keywords: [path]) else {
            return ([], [])
        }
        let name = String(path.dropFirst(start))
        let (inName, inPath) = match.highlights(subtitle: path)
        let offsets = inPath.map { path.distance(from: path.startIndex, to: $0) }
        let own = inName.map { name.distance(from: name.startIndex, to: $0) }
        return (
            Set(own + offsets.filter { $0 >= start }.map { $0 - start }).sorted(),
            offsets.filter { $0 < folder ?? 0 }
        )
    }

    // MARK: Moves

    public func select(_ id: Row.ID) {
        selections[mode] = id
        // The user moved on: a read that's still coming doesn't take the selection back.
        revealing[mode] = nil
    }

    /// The row `offset` below the selected one (above when negative), stopping at the ends.
    public func move(by offset: Int) {
        let rows = rows
        guard !rows.isEmpty else { return }
        let index = rows.firstIndex { $0.id == selection }
        select(rows[index.map { min(max($0 + offset, 0), rows.count - 1) } ?? 0].id)
    }

    /// Opens or closes a folder.
    public func toggle(_ id: Row.ID) {
        guard id.folder else { return }
        toggled[id.section, default: []].formSymmetricDifference([id.path])
        layOut(id.section)
    }

    /// Opens the selected folder.
    public func openFolder() {
        guard let selected else { return }
        switch selected.tree.kind {
        case .folder(open: false): toggle(selected.id)
        case .folder(open: true), .file: break
        }
    }

    /// Closes the selected folder; on a closed one or a file, selects the folder it's in.
    public func closeFolder() {
        guard let selected else { return }
        switch selected.tree.kind {
        case .folder(open: true): toggle(selected.id)
        case .folder(open: false), .file:
            guard let parent = selected.tree.parent else { return }
            select(Row.ID(section: selected.id.section, path: parent, folder: true))
        }
    }
}
