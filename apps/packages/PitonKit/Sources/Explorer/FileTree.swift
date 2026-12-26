import Foundation

/// One row of a file tree: a folder or a file, with its depth and the folder it's in.
public struct FileTreeRow: Hashable, Sendable {
    public enum Kind: Hashable, Sendable {
        case folder(open: Bool)
        case file
    }

    public let name: String
    /// From the checkout's top folder.
    public let path: String
    public let depth: Int
    /// The folder it's in; nil at the top.
    public let parent: String?
    public let kind: Kind
}

/// Paths as a tree: in each folder its folders first, then its files, each by name as the Finder orders them.
public struct FileTree: Sendable {
    private indirect enum Node: Sendable {
        case folder(name: String, path: String, children: [Node])
        case file(name: String, path: String)
    }

    private let top: [Node]

    public init(_ paths: [String]) {
        top = Self.nodes(paths.map { (path: $0, rest: $0[...]) }, in: nil)
    }

    /// The nodes of one folder, from the paths under it: `rest` is each one's part below the folder.
    private static func nodes(_ paths: [(path: String, rest: Substring)], in folder: String?) -> [Node] {
        var folders: [Substring: [(path: String, rest: Substring)]] = [:]
        var files: [(name: String, path: String)] = []
        for (path, rest) in paths {
            if let slash = rest.firstIndex(of: "/") {
                folders[rest[..<slash], default: []].append((path, rest[rest.index(after: slash)...]))
            } else {
                files.append((String(rest), path))
            }
        }
        let ordered = { (a: String, b: String) in a.localizedStandardCompare(b) == .orderedAscending }
        return folders.map { (name: String($0.key), under: $0.value) }
            .sorted { ordered($0.name, $1.name) }
            .map { name, under in
                let path = folder.map { "\($0)/\(name)" } ?? name
                return .folder(name: name, path: path, children: nodes(under, in: path))
            }
            + files.sorted { ordered($0.name, $1.name) }.map { .file(name: $0.name, path: $0.path) }
    }

    /// The rows shown, top to bottom: a closed folder's content isn't.
    public func rows(isOpen: (String) -> Bool) -> [FileTreeRow] {
        var rows: [FileTreeRow] = []
        func add(_ nodes: [Node], depth: Int, parent: String?) {
            for node in nodes {
                switch node {
                case .folder(let name, let path, let children):
                    let open = isOpen(path)
                    rows.append(
                        FileTreeRow(name: name, path: path, depth: depth, parent: parent, kind: .folder(open: open)))
                    if open { add(children, depth: depth + 1, parent: path) }
                case .file(let name, let path):
                    rows.append(FileTreeRow(name: name, path: path, depth: depth, parent: parent, kind: .file))
                }
            }
        }
        add(top, depth: 0, parent: nil)
        return rows
    }
}
