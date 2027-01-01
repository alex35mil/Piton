import AppKit
import Testing

@testable import PitonScreens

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

    /// Two trust questions in a row, by the keys: each opens on Trust, Tab moves, and Escape and ⌘W cancel only their own.
    @Test(arguments: [
        (["key return", "wait 300", "key escape"], ["folder: trusted", "repository: cancelled"]),
        (["key return", "wait 300", "key return"], ["folder: trusted", "repository: trusted"]),
        (["key command+w"], ["folder: cancelled"]),
        (
            ["key tab", "key tab", "key space", "wait 300", "key command+w"],
            ["folder: declined", "repository: cancelled"]
        ),
    ])
    func trustQuestionsAreAnsweredByKeys(_ steps: [String], _ answers: [String]) async throws {
        let run = try await render(
            ["trust/folder", "--layout", "mac", "--appearance", "light", "--elements"] + steps.flatMap { ["--do", $0] })
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0)
        for answer in answers { #expect(run.output.contains("statictext \"\(answer)\""), "\(run.output)") }
        if steps.contains("key tab") {
            #expect(run.output.contains(#"key tab → focus: button "DON\'T TRUST""#), "\(run.output)")
        }
        if steps.count > 1 {
            #expect(run.output.contains(#"wait 300 → focus: button "TRUST""#), "the second opens like the first")
        }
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
        "window", "previews", "sessions", "session", "question", "search", "settings", "setup", "trust", "credentials",
        "widgets", "components",
    ]

    /// Spread neighboring screens (often the same, expensive window) across processes. Balance by pictures,
    /// not feature groups. Keep each screen's layouts together, as when asked for by name.
    private struct Batch: Sendable {
        var selectors: [String] = []
        var pictures: [String] = []
    }

    private static let batches: [Batch] = {
        let jobs = max(1, min(12, ProcessInfo.processInfo.activeProcessorCount - 2))
        var batches = Array(repeating: Batch(), count: jobs)
        // Keep exercising the command's group syntax end to end, on one small group.
        let group = "sessions/"
        let singles = Screen.all.filter { !$0.name.hasPrefix(group) }.map { ($0.name, [$0]) }
        let requests = [(group, Screen.all.filter { $0.name.hasPrefix(group) })] + singles
        for (selector, screens) in requests {
            let index = batches.indices.min { batches[$0].pictures.count < batches[$1].pictures.count }!
            batches[index].selectors.append(selector)
            for screen in screens {
                let name = screen.name.replacing("/", with: "-")
                for layout in ScreenLayout.allCases where screen.sizes[layout] != nil {
                    batches[index].pictures.append("\(name)-\(layout.rawValue)-dark.png")
                }
            }
        }
        return batches.filter { !$0.selectors.isEmpty }
    }()

    @Test(arguments: batches.indices)
    func everyScreenDraws(batch: Int) async throws {
        let expected = Self.batches[batch]
        let run = try await render(expected.selectors + ["--appearance", "dark"])
        defer { try? FileManager.default.removeItem(at: run.folder) }
        #expect(run.code == 0, "\(run.output)")
        #expect(!run.output.contains("note:"), "\(run.output)")
        let files = try FileManager.default.contentsOfDirectory(atPath: run.folder.path)
        let printed = run.output.split(separator: "\n").filter { $0.hasSuffix(".png") }.map {
            URL(filePath: String($0)).lastPathComponent
        }
        #expect(!expected.pictures.isEmpty)
        #expect(files.sorted() == expected.pictures.sorted())
        #expect(printed.sorted() == expected.pictures.sorted())
    }

    /// The command lists every screen and each group selector finds exactly its members.
    @Test func everyScreenIsInAGroup() async throws {
        let list = try await render()
        defer { try? FileManager.default.removeItem(at: list.folder) }
        #expect(list.code == 0)
        let names = list.output.split(separator: "\n").filter { $0.hasPrefix("  ") }.compactMap {
            $0.split(separator: " ").first.map(String.init)
        }
        #expect(names == Screen.all.map(\.name))
        #expect(Set(names.compactMap { $0.split(separator: "/").first.map(String.init) }) == Set(Self.groups))
        for group in Self.groups {
            let selected = Screen.named("\(group)/").map(\.name)
            #expect(selected == names.filter { $0.hasPrefix("\(group)/") })
        }
    }
}
