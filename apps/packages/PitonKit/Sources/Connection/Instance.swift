import Foundation

/// Which Piton the app belongs to: the installed one, or the dev instance a branch runs beside it on the Mac (`mise run
/// dev`; "The dev instance" in docs/design.md). It decides where the daemon is reached and where the app keeps its own
/// files, so Piton and Piton Dev share nothing, on the Mac, the iPhone, and the iPad.
public enum Instance: String, Sendable, Hashable, CaseIterable {
    case installed
    case dev

    /// The bundle's Info.plist key that names the instance: only Piton Dev's has it.
    static let infoKey = "PitonInstance"

    /// The running app's: `installed` for anything whose bundle doesn't say.
    public static let current = Instance(info: Bundle.main.object(forInfoDictionaryKey: infoKey))

    init(info: Any?) {
        self = (info as? String).flatMap(Instance.init(rawValue:)) ?? .installed
    }

    /// The dev instance's folder, recreated at every start (`cli/src/dev/instance.rs`).
    public static func devRoot(home: URL = .homeDirectory) -> URL {
        home.appending(path: ".local/state/piton-dev", directoryHint: .isDirectory)
    }

    /// The daemon's Unix socket. Fixed: the daemon's `socket` setting is an override for tests and development, and a
    /// daemon using any other socket runs without the Mac app (docs/daemon.md).
    public func endpoint(home: URL = .homeDirectory) -> Endpoint {
        switch self {
        case .installed: .local(socket: home.appending(path: ".local/state/piton/piton.sock").path)
        case .dev: .local(socket: Self.devRoot(home: home).appending(path: "state/piton.sock").path)
        }
    }

    /// The port the daemon serves the phone and the iPad on, until the user sets another (the dev one's is
    /// `cli/src/dev/instance.rs`'s).
    public var port: Int {
        switch self {
        case .installed: 7357
        case .dev: 7358
        }
    }

    /// Where the Mac's logs go, the daemon's and the app's.
    func logs(home: URL = .homeDirectory) -> URL {
        switch self {
        case .installed: home.appending(path: ".local/state/piton/logs", directoryHint: .isDirectory)
        case .dev: Self.devRoot(home: home).appending(path: "logs", directoryHint: .isDirectory)
        }
    }

    /// Where the app keeps its unsent work. The dev instance's never outlives it, so what one start didn't send doesn't
    /// reach the next: on the Mac it's in the instance's folder; a device can't tell when that's recreated, so it keeps
    /// none.
    func unsent(home: URL = .homeDirectory) -> UnsentStorage {
        switch self {
        case .installed:
            return .directory(
                URL.applicationSupportDirectory.appending(path: "Piton/Unsent", directoryHint: .isDirectory))
        case .dev:
            #if os(iOS)
                return .memory
            #else
                return .directory(Self.devRoot(home: home).appending(path: "unsent", directoryHint: .isDirectory))
            #endif
        }
    }
}
