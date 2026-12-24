import Foundation
import Testing

@testable import PitonKit

struct InstanceTests {
    private let home = URL(filePath: "/h", directoryHint: .isDirectory)

    @Test func theBundleNamesTheInstance() {
        #expect(Instance(info: "dev") == .dev)
        #expect(Instance(info: nil) == .installed)
        #expect(Instance(info: "other") == .installed)
        #expect(Instance.current == .installed)
    }

    /// The daemon's own paths (`cli/src/config/model/daemon.rs`), and nothing shared between the two.
    @Test func eachInstanceHasItsOwnFiles() {
        #expect(Instance.installed.endpoint(home: home) == .local(socket: "/h/.local/state/piton/piton.sock"))
        #expect(Instance.dev.endpoint(home: home) == .local(socket: "/h/.local/state/piton-dev/state/piton.sock"))
        #expect(Instance.installed.logs(home: home).path == "/h/.local/state/piton/logs")
        #expect(Instance.dev.logs(home: home).path == "/h/.local/state/piton-dev/logs")
        let unsent = home.appending(path: ".local/state/piton-dev/unsent", directoryHint: .isDirectory)
        #expect(Instance.dev.unsent(home: home) == .directory(unsent))
        #expect(Instance.installed.port != Instance.dev.port)
        #expect(Instance.installed.unsent(home: home) != Instance.dev.unsent(home: home))
    }
}
