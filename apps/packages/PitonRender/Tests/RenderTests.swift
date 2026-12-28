import AppKit
import Testing

/// `piton-render` as `mise run apps:render` runs it: a process of its own, since it replaces its app, key window, and
/// pasteboard, which other tests in this one use.
struct RenderTests {
    private struct Run {
        let code: Int32
        let output: String
        let folder: URL

        func picture(_ name: String) throws -> NSBitmapImageRep {
            try #require(NSBitmapImageRep(data: Data(contentsOf: folder.appending(path: "\(name).png"))))
        }
    }

    /// The build's folder, where the tests' own bundle is too.
    private final class Here {}

    private func render(_ arguments: String...) async throws -> Run { try await render(arguments) }

    private func render(_ arguments: [String]) async throws -> Run {
        let folder = FileManager.default.temporaryDirectory.appending(path: "piton-render-test-\(UUID().uuidString)")
        let process = Process()
        process.executableURL = Bundle(for: Here.self).bundleURL.deletingLastPathComponent()
            .appending(path: "piton-render")
        process.arguments = arguments + ["--out", folder.path]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        let ended = AsyncStream<Void>.makeStream()
        process.terminationHandler = { _ in ended.continuation.finish() }
        try process.run()
        // Ends one that hangs, which ends the read below. Killed: an app takes a polite end in its own time.
        let limit = Task {
            try await Task.sleep(for: .seconds(180))
            kill(process.processIdentifier, SIGKILL)
        }
        defer { limit.cancel() }
        let output = await Task.detached { pipe.fileHandleForReading.readDataToEndOfFile() }.value
        for await _ in ended.stream {}
        return Run(code: process.terminationStatus, output: String(decoding: output, as: UTF8.self), folder: folder)
    }

    private func brightness(_ picture: NSBitmapImageRep) -> CGFloat {
        picture.colorAt(x: picture.pixelsWide - 4, y: picture.pixelsHigh - 4)?.usingColorSpace(.deviceRGB)?
            .brightnessComponent ?? 0
    }

    @Test func aScreenIsDrawnInBothAppearancesAtItsSizes() async throws {
        let run = try await render("components/fields")
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0, "\(run.output)")
        let light = try run.picture("components-fields-mac-light")
        let dark = try run.picture("components-fields-mac-dark")
        #expect(light.pixelsWide == 800 && light.pixelsHigh == 640, "two pixels a point")
        #expect(try run.picture("components-fields-phone-light").pixelsWide == 780)
        #expect(brightness(light) > 0.8 && brightness(dark) < 0.2)
    }

    @Test func typingAndKeysReachTheFocusedField() async throws {
        let run = try await render(
            "components/fields", "--layout", "mac", "--appearance", "dark", "--do", "click Name", "--do", "type Hi!",
            "--do", "key left delete", "--do", "key command+a", "--do", "key tab")
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0)
        #expect(run.output.contains(#"type Hi! → focus: text "Name", "Hi!", caret at 3"#), "\(run.output)")
        #expect(run.output.contains(#"key left delete → focus: text "Name", "H!", caret at 1"#))
        #expect(run.output.contains(#"key command+a → focus: text "Name", "H!", selected 0..<2"#))
        #expect(run.output.contains(#"key tab → focus: text "Notes""#))
    }

    /// The app's own shortcuts and pickers, in its whole window.
    @Test func theWindowsKeysOpenAndMoveThroughAPicker() async throws {
        let run = try await render(
            "window/idle", "--appearance", "light", "--do", "shot before", "--do", "key command+t", "--do",
            "type Paint",
            "--do", "shot open", "--do", "key return", "--elements")
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0)
        #expect(run.output.contains(#"key return → focus: text "Steer or follow up…""#), "\(run.output)")
        #expect(run.output.contains(#"heading "Paint titles by state""#), "the session it chose is shown")
        #expect(
            try run.picture("window-idle-mac-light-before").tiffRepresentation
                != run.picture("window-idle-mac-light-open").tiffRepresentation)
    }

    /// Typed fast with the focus elsewhere, the keys reach the prompt box in order at the caret it had, and leave the caret
    /// after them. Several times over: a second restore of the caret lands among them only now and then.
    @Test(arguments: [
        ["key control+shift+left"], ["key control+shift+right"], ["double-click 400,684"],
        ["key control+shift+left", "double-click 400,684"], ["key control+shift+left", "key control+shift+right"],
    ])
    func keysTypedElsewhereArriveInOrder(_ elsewhere: [String]) async throws {
        for (draft, before, after) in [
            (["type x", "key delete"], "", ""), (["type abcd", "key left left"], "ab", "cd"),
        ] {
            let rounds = ["12", "345", "67", "890", "12", "345"]
            let steps = draft + ["wait 100"] + rounds.flatMap { elsewhere + ["type \($0)", "wait 100"] } + ["wait 200"]
            let run = try await render(
                ["previews/entry", "--appearance", "dark"] + steps.flatMap { ["--do", $0] })
            defer { try? FileManager.default.removeItem(at: run.folder) }
            let typed = before + rounds.joined()
            #expect(
                run.output.contains(
                    #"wait 200 → focus: text "Message", "\#(typed + after)", caret at \#(typed.count)"#),
                "\(run.output)")
        }
    }

    /// A window opened on a session that's loaded already watches it: its context comes only then.
    @Test func aWindowWatchesTheSessionItOpensOn() async throws {
        let run = try await render("window/idle", "--appearance", "dark", "--elements")
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0 && run.output.contains(#"statictext "LIMITS""#), "\(run.output)")
    }

    @Test func clicksOpenMenusAndLinksAreOnlySaid() async throws {
        let select = try await render(
            "components/fields", "--layout", "mac", "--appearance", "dark", "--do", "click Claude Opus", "--do",
            "click Claude Sonnet", "--elements")
        defer { try? FileManager.default.removeItem(at: select.folder) }
        #expect(select.code == 0 && select.output.contains(#"button "Claude Sonnet""#), "\(select.output)")
        let link = try await render(
            "question/text", "--layout", "mac", "--appearance", "dark", "--do", "click Open page")
        defer { try? FileManager.default.removeItem(at: link.folder) }
        #expect(link.code == 0 && link.output.contains("opened https://example.com/start"), "\(link.output)")
        let menu = try await render(
            "sessions/list", "--layout", "mac", "--appearance", "dark", "--do", "right-click Fix login")
        defer { try? FileManager.default.removeItem(at: menu.folder) }
        #expect(menu.code == 0 && menu.output.contains("a system menu, not shown: Rename…"), "\(menu.output)")
    }

    @Test func aConversationScrolls() async throws {
        let run = try await render(
            "session/idle", "--layout", "phone", "--appearance", "dark", "--do", "shot end", "--do", "scroll -200")
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0)
        #expect(
            try run.picture("session-idle-phone-dark").tiffRepresentation
                != run.picture("session-idle-phone-dark-end").tiffRepresentation)
    }

    @Test func whatCantBeDoneFails() async throws {
        let label = try await render("components/fields", "--layout", "mac", "--do", "click Nowhere")
        #expect(label.code == 1 && label.output.contains(#"nothing on screen is labeled "Nowhere""#))
        let screen = try await render("no/such")
        #expect(screen.code == 1 && screen.output.contains(#"no screen "no/such""#))
        let layout = try await render("window/idle", "--layout", "phone")
        #expect(layout.code == 1 && layout.output.contains("no such layout"))
        #expect(try await render("--do", "clik 1,2").code == 2)
        for run in [label, screen] { try? FileManager.default.removeItem(at: run.folder) }
    }

    /// The groups of screens.
    private static let groups = [
        "window", "previews", "sessions", "session", "question", "search", "settings", "setup", "widgets", "components",
    ]

    /// Every prepared screen draws, and its data is still what the app reads and asks for. A group at a time, so they run
    /// side by side.
    @Test(arguments: groups)
    func everyScreenDraws(group: String) async throws {
        let run = try await render("\(group)/", "--appearance", "dark")
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0, "\(run.output)")
        #expect(!run.output.contains("note:"), "\(run.output)")
        let drawn = try FileManager.default.contentsOfDirectory(atPath: run.folder.path).count
        #expect(drawn > 0 && drawn == run.output.split(separator: "\n").count { $0.hasSuffix(".png") })
    }

    /// `groups` has all there are.
    @Test func everyScreenIsInAGroup() async throws {
        let list = try await render()
        let groups = Set(
            list.output.split(separator: "\n").filter { $0.hasPrefix("  ") }.compactMap {
                $0.split(separator: "/").first
            }
            .map { $0.trimmingCharacters(in: .whitespaces) })
        #expect(groups == Set(Self.groups))
    }
}
