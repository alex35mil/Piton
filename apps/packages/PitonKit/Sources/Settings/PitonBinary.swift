#if os(macOS)
    import Foundation

    /// The `piton` command-line tool the app runs for a host's setup, by where it came from.
    public enum PitonBinary: Sendable, Hashable {
        /// Inside this app (a packaged build), with the daemon the app can register.
        case bundled(URL)
        /// Installed on this Mac: what a development build uses.
        case installed(URL)

        /// Its place in the app. Never `Contents/MacOS`: on a volume that ignores case (the Mac's default), `piton` there
        /// is the app's own executable, `Piton`.
        static let bundledPath = "Contents/Helpers/piton"
        /// Where a development build looks, under the home folder: the CLI link, then `mise run cli:install`'s.
        static let installedPaths = [".local/bin/piton", ".cargo/bin/piton"]

        public var url: URL {
            switch self {
            case .bundled(let url), .installed(let url): url
            }
        }

        /// The running app's; nil when there's none.
        public static var current: PitonBinary? {
            find(app: Bundle.main.bundleURL, executable: Bundle.main.executableURL, home: .homeDirectory)
        }

        /// The first of the app's own copy and the installed ones that can run and isn't `executable`, the app itself:
        /// run as `piton`, the app would only open another of its windows.
        static func find(app: URL, executable: URL?, home: URL) -> PitonBinary? {
            let candidates =
                [PitonBinary.bundled(app.appending(path: bundledPath))]
                + installedPaths.map { .installed(home.appending(path: $0).resolvingSymlinksInPath()) }
            return candidates.first { candidate in
                FileManager.default.isExecutableFile(atPath: candidate.url.path)
                    && !isSameFile(candidate.url, executable)
            }
        }

        /// Whether both are one file, whatever links lead to it and whatever case its path is written in.
        private static func isSameFile(_ a: URL, _ b: URL?) -> Bool {
            guard let a = identity(a), let b = b.flatMap(identity) else { return false }
            return a.isEqual(b)
        }

        private static func identity(_ url: URL) -> (any NSObjectProtocol)? {
            try? url.resolvingSymlinksInPath().resourceValues(forKeys: [.fileResourceIdentifierKey])
                .fileResourceIdentifier
        }
    }
#endif
