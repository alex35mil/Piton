import CryptoKit
import Foundation

/// Where a store keeps its unsent work (`UnsentWork`), so it outlives the app: one folder per endpoint, so the local
/// socket and each remote address keep their own, holding `queue.json` and each waiting image's data in `images/`.
/// See "Client storage" in docs/design.md.
public enum UnsentStorage: Sendable, Hashable {
    /// Folders under this one.
    case directory(URL)
    /// Nowhere: for stores that never send (UI tests, the bench), and Piton Dev on a device.
    case memory

    /// The running app's: `Piton/Unsent` in Application Support, or the dev instance's own.
    public static var device: UnsentStorage { Instance.current.unsent() }

    /// The endpoint's folder, named by a hash of the endpoint so an address or a socket path never becomes a path.
    func folder(for endpoint: Endpoint) -> URL? {
        switch self {
        case .memory:
            return nil
        case .directory(let root):
            let encoder = JSONEncoder()
            encoder.outputFormatting = .sortedKeys
            // An endpoint is a string or a URL: it always encodes.
            guard let data = try? encoder.encode(endpoint) else { return nil }
            let name = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            return root.appending(path: name, directoryHint: .isDirectory)
        }
    }
}

/// The file's contents: versioned, so a format change sets an older file aside instead of misreading it.
private struct UnsentFile: Codable {
    static let version = 2
    let version: Int
    let entries: [UnsentEntry]
}

/// What loading found.
enum UnsentLoad: Equatable {
    /// Nothing kept.
    case none
    case work(UnsentWork)
    /// The file didn't decode or has another version: moved aside (with its images), and nothing is loaded.
    case setAside
    /// The folder couldn't be read: nothing is loaded, and it's left as it is.
    case failed(code: Int)
}

/// Writes a store's unsent work to its folder, off the main thread: the store hands it values and goes on. Only the
/// latest queue is written, so a burst of changes is one write and an older one never lands after a newer one.
actor UnsentWriter {
    private let folder: URL?
    /// Images stored whose entry no written queue has listed yet: a write of an older queue doesn't remove them.
    private var fresh: Set<String> = []
    /// The newest queue written, by the order the store made them: an older one arriving late is skipped.
    private var written: UInt64 = 0
    /// The last failure, for diagnostics.
    private(set) var lastFailure: Int?

    init(_ storage: UnsentStorage, endpoint: Endpoint) {
        folder = storage.folder(for: endpoint)
    }

    private var queueFile: URL? { folder?.appending(path: "queue.json") }
    private func imageFile(_ id: String) -> URL? { folder?.appending(path: "images/\(id)") }

    /// Loads what an earlier run left.
    func load(now: Date = Date()) -> UnsentLoad {
        guard let folder, let queueFile else { return .none }
        let data: Data
        do {
            data = try Data(contentsOf: queueFile)
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            return .none
        } catch {
            return .failed(code: (error as NSError).code)
        }
        if let work = Self.work(in: data) ?? Self.converted(data).flatMap(Self.work(in:)) { return .work(work) }
        // Unique, so a folder set aside earlier is never in the way.
        let stamp = "\(Int64(now.timeIntervalSince1970 * 1000))-\(UUID().uuidString.prefix(8))"
        let aside = folder.deletingLastPathComponent().appending(
            path: "\(folder.lastPathComponent).unreadable-\(stamp)", directoryHint: .isDirectory)
        do {
            try FileManager.default.moveItem(at: folder, to: aside)
            return .setAside
        } catch {
            return .failed(code: (error as NSError).code)
        }
    }

    private static func work(in data: Data) -> UnsentWork? {
        guard let file = try? JSONDecoder().decode(UnsentFile.self, from: data), file.version == UnsentFile.version
        else { return nil }
        return UnsentWork(entries: file.entries)
    }

    /// A queue an earlier app left, in today's form, so the user's unsent text outlives a change of it. Only used when the
    /// file doesn't decode as it is; an entry this doesn't know how to convert stays as it was, and so the whole queue is
    /// set aside. It goes once the user keeps the Piton with the new database (#1191).
    private static func converted(_ data: Data) -> Data? {
        guard case .object(var file)? = try? JSONDecoder().decode(JSON.self, from: data),
            case .array(let entries)? = file["entries"]
        else { return nil }
        file["entries"] = .array(entries.map(converted(entry:)))
        return try? JSONEncoder().encode(JSON.object(file))
    }

    /// The entries with a target: a new session's had one `reviewer` in its choice, now the list `reviewers`, and its
    /// project's folder, now said to be one (`DraftProject.path`).
    private static func converted(entry: JSON) -> JSON {
        guard case .object(let named) = entry else { return entry }
        return .object(
            named.mapValues { value in
                guard case .object(var value) = value, case .object(var made)? = value["_0"],
                    case .object(var target)? = made["target"]
                else { return value }
                if case .object(var choice)? = target["choice"],
                    let reviewer = choice.removeValue(forKey: "reviewer")
                {
                    choice["reviewers"] = .array([reviewer])
                    target["choice"] = .object(choice)
                }
                if let path = target["project"]?.string { target["project"] = .object(["path": .string(path)]) }
                made["target"] = .object(target)
                value["_0"] = .object(made)
                return .object(value)
            })
    }

    /// An image's data, written before its entry is.
    func storeImage(_ id: String, data: Data) throws {
        guard let file = imageFile(id) else { return }
        fresh.insert(id)
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try data.write(to: file, options: .atomic)
    }

    /// An image removed before any written queue listed it: its data goes.
    func discardImage(_ id: String) {
        fresh.remove(id)
        if let file = imageFile(id) { try? FileManager.default.removeItem(at: file) }
    }

    /// An image's data, from an earlier run or this one.
    func image(_ id: String) -> Data? {
        imageFile(id).flatMap { try? Data(contentsOf: $0) }
    }

    /// Writes `work`, made as number `version` (counting up), and returns once it's on disk. One made before the last
    /// written is skipped: the actor runs writes one at a time, but not necessarily in the order they were asked for.
    func write(_ work: UnsentWork, version: UInt64) {
        guard folder != nil, version > written else { return }
        written = version
        do {
            try commit(work)
            lastFailure = nil
        } catch {
            lastFailure = (error as NSError).code
        }
    }

    /// The queue file, and the image files only the queue's entries still list; nothing left removes the folder.
    private func commit(_ work: UnsentWork) throws {
        guard let folder, let queueFile else { return }
        let fileManager = FileManager.default
        if work.isEmpty && fresh.isEmpty {
            do {
                try fileManager.removeItem(at: folder)
            } catch let error as CocoaError where error.code == .fileNoSuchFile {}
            return
        }
        try fileManager.createDirectory(at: folder, withIntermediateDirectories: true)
        let file = UnsentFile(version: UnsentFile.version, entries: work.entries)
        try JSONEncoder().encode(file).write(to: queueFile, options: .atomic)
        let listed = Set(
            work.entries.compactMap { entry -> String? in
                switch entry {
                case .attach(let image): image.id
                case .message, .detach, .text, .change: nil
                }
            })
        fresh.subtract(listed)
        let images = folder.appending(path: "images", directoryHint: .isDirectory)
        for name in (try? fileManager.contentsOfDirectory(atPath: images.path)) ?? []
        where !listed.contains(name) && !fresh.contains(name) {
            try? fileManager.removeItem(at: images.appending(path: name))
        }
    }
}
