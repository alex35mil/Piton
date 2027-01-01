import Foundation
import PitonKit

extension ProjectRef {
    /// A made-up project whose source checkout is at `path`, for prepared data and tests: the same number for the same
    /// path, wherever it's asked for.
    public static func at(_ path: String) -> ProjectRef {
        // FNV-1a, kept within what a JSON number holds exactly.
        let hash = path.utf8.reduce(UInt64(0xcbf2_9ce4_8422_2325)) { ($0 ^ UInt64($1)) &* 0x100_0000_01b3 }
        return ProjectRef(id: hash % 1_000_000_007, name: URL(fileURLWithPath: path).lastPathComponent, path: path)
    }

    /// As the daemon sends it.
    public var json: JSON {
        .object(["id": .integer(Int64(id)), "name": .string(name), "path": .string(path)])
    }
}

extension DraftProject {
    /// How a new session names `ProjectRef.at(path)`, on the host the daemon's own fixtures are from.
    public static func at(_ path: String) -> DraftProject {
        .known(ProjectRef.at(path).id, host: "0123456789abcdef0123456789abcdef")
    }

    /// As it's sent.
    public var json: JSON {
        switch self {
        case .known(let id, let host): .object(["id": .integer(Int64(id)), "host": .string(host)])
        case .path(let path): .object(["path": .string(path)])
        }
    }
}
