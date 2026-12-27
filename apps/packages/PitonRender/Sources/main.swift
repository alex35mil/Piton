import AppKit

@testable import PitonKit

// piton-render: draws the app's screens from fixed data to PNGs, and does clicks and keys to them first, with nothing shown
// and no app launched (docs/development.md, "Seeing and driving the UI"). `mise run apps:render` builds and runs it.

// The drawn app's log records are nobody's: not in the installed app's files.
let logs = FileManager.default.temporaryDirectory.appending(
    path: "piton-render-\(ProcessInfo.processInfo.processIdentifier)")
setenv("PITON_LOGS_DIR", logs.path, 1)

do throws(RenderOptions.Problem) {
    let options = try RenderOptions(parsing: Array(CommandLine.arguments.dropFirst()))
    let app = RenderApp.start()
    Task { @MainActor in
        setvbuf(stdout, nil, _IOLBF, 0)
        let code = await RenderCommand(app: app, options: options).run()
        try? FileManager.default.removeItem(at: logs)
        exit(code)
    }
    app.run()
} catch {
    FileHandle.standardError.write(Data("piton-render: \(error)\n".utf8))
    exit(2)
}
