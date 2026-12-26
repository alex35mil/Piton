#if os(macOS)
    import Foundation
    import Testing

    @testable import PitonKit

    /// Which `piton` the app runs, over a stand-in for the app and the home folder.
    struct PitonBinaryTests {
        private let root: URL
        private var app: URL { root.appending(path: "Piton.app") }
        private var executable: URL { app.appending(path: "Contents/MacOS/Piton") }
        private var home: URL { root.appending(path: "home") }

        init() throws {
            root = FileManager.default.temporaryDirectory.resolvingSymlinksInPath()
                .appending(path: "PitonBinaryTests-\(UUID().uuidString)")
            try program(at: executable)
        }

        private func program(at url: URL) throws {
            let files = FileManager.default
            try files.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data("#!/bin/sh\n".utf8).write(to: url)
            try files.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
        }

        private func link(_ url: URL, to target: URL) throws {
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try FileManager.default.createSymbolicLink(at: url, withDestinationURL: target)
        }

        private var found: PitonBinary? { PitonBinary.find(app: app, executable: executable, home: home) }

        /// On a volume that ignores case, `Contents/MacOS/piton` is the app: it isn't even looked at.
        @Test func anAppWithoutPitonHasNone() {
            defer { try? FileManager.default.removeItem(at: root) }
            #expect(found == nil)
        }

        @Test func theAppsOwnCopyComesFirst() throws {
            defer { try? FileManager.default.removeItem(at: root) }
            let installed = home.appending(path: ".cargo/bin/piton")
            try program(at: installed)
            #expect(found == .installed(installed))
            let bundled = app.appending(path: "Contents/Helpers/piton")
            try program(at: bundled)
            #expect(found?.url.path == bundled.path)
            #expect(found == .bundled(bundled))
        }

        /// A link to the app is the app, by its name or by the one `piton` finds it under.
        @Test(arguments: ["Contents/MacOS/Piton", "Contents/MacOS/piton"])
        func theAppItselfIsNeverPiton(_ target: String) throws {
            defer { try? FileManager.default.removeItem(at: root) }
            try link(home.appending(path: ".local/bin/piton"), to: app.appending(path: target))
            try link(app.appending(path: "Contents/Helpers/piton"), to: executable)
            #expect(found == nil)
            let installed = home.appending(path: ".cargo/bin/piton")
            try program(at: installed)
            #expect(found == .installed(installed))
        }
    }
#endif
