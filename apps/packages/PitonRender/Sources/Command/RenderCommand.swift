import AppKit
import SwiftUI

@testable import PitonKit
@testable import PitonUI

/// `piton-render`'s arguments.
struct RenderOptions: Equatable, Sendable {
    var screens: [String] = []
    /// Empty: every one the screen has.
    var layouts: [Layout] = []
    var appearances: [PitonKit.Appearance] = [.light, .dark]
    var size: CGSize?
    var steps: [Step] = []
    var elements = false
    var out = "apps/.build/renders"

    enum Problem: Error, Equatable, CustomStringConvertible {
        case unknownFlag(String)
        case missingValue(String)
        case badValue(flag: String, value: String, expected: String)
        case badStep(Step.Problem)

        var description: String {
            switch self {
            case .unknownFlag(let flag): "no option \(flag)"
            case .missingValue(let flag): "\(flag) needs a value"
            case .badValue(let flag, let value, let expected): "\(flag) \(value.debugDescription): expected \(expected)"
            case .badStep(let problem): "\(problem)"
            }
        }
    }

    init(parsing arguments: [String]) throws(Problem) {
        var appearances: [PitonKit.Appearance] = []
        var rest = arguments[...]
        while let argument = rest.popFirst() {
            guard argument.hasPrefix("--") else {
                screens.append(argument)
                continue
            }
            if argument == "--elements" {
                elements = true
                continue
            }
            guard ["--layout", "--appearance", "--size", "--do", "--out"].contains(argument) else {
                throw .unknownFlag(argument)
            }
            guard let value = rest.popFirst() else { throw .missingValue(argument) }
            switch argument {
            case "--layout":
                guard let layout = Layout(rawValue: value) else {
                    throw .badValue(flag: argument, value: value, expected: "mac or phone")
                }
                layouts.append(layout)
            case "--appearance":
                guard let appearance = PitonKit.Appearance(rawValue: value) else {
                    throw .badValue(flag: argument, value: value, expected: "light or dark")
                }
                appearances.append(appearance)
            case "--size":
                let sides = value.split(separator: "x").compactMap { Double($0) }
                guard sides.count == 2, sides.allSatisfy({ (1...4000).contains($0) }) else {
                    throw .badValue(flag: argument, value: value, expected: "WIDTHxHEIGHT in points, 4000 at most")
                }
                size = CGSize(width: sides[0], height: sides[1])
            case "--do":
                do throws(Step.Problem) { steps.append(try Step(parsing: value)) } catch { throw .badStep(error) }
            default: out = value
            }
        }
        if !appearances.isEmpty { self.appearances = appearances }
    }
}

/// Draws the screens asked for and says what it did: `mise run apps:render`.
@MainActor
struct RenderCommand {
    let app: RenderApp
    let options: RenderOptions

    /// Why a screen has no picture.
    enum Problem: Error, CustomStringConvertible {
        case notConnected
        case undecodable([String])
        case noPicture
        case cannotWrite(String, String)

        var description: String {
            switch self {
            case .notConnected: "the app's store didn't connect to the fixture daemon"
            case .undecodable(let lines): "the app can't read the fixture daemon's \(lines.joined(separator: "; "))"
            case .noPicture: "the window drew nothing"
            case .cannotWrite(let path, let why): "can't write \(path): \(why)"
            }
        }
    }

    /// Returns the exit code.
    func run() async -> Int32 {
        guard !options.screens.isEmpty else {
            list()
            return 0
        }
        var screens: [Screen] = []
        for name in options.screens {
            let named = Screen.named(name)
            guard !named.isEmpty else {
                fail("no screen \(name.debugDescription); without a name, the command lists them all")
                return 1
            }
            screens += named.filter { screen in !screens.contains { $0.name == screen.name } }
        }
        let folder = URL(fileURLWithPath: options.out, isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        } catch {
            fail("can't make \(options.out): \(error.localizedDescription)")
            return 1
        }
        var failed = false
        var drawn = false
        for screen in screens {
            let layouts = (options.layouts.isEmpty ? Layout.allCases : options.layouts).filter {
                screen.sizes[$0] != nil
            }
            if layouts.isEmpty {
                // In a group, the others are drawn; one asked for by its name isn't what was asked.
                print("\(screen.name): not drawn, it has no such layout")
                if options.screens.contains(screen.name) { failed = true }
            }
            for layout in layouts {
                for appearance in options.appearances {
                    print("\(screen.name) \(layout.rawValue) \(appearance.rawValue)")
                    do {
                        try await draw(screen, layout, appearance)
                        drawn = true
                    } catch {
                        failed = true
                        fail("\(screen.name) \(layout.rawValue) \(appearance.rawValue): \(error)")
                    }
                }
            }
        }
        guard drawn else {
            fail("nothing drawn")
            return 1
        }
        return failed ? 1 : 0
    }

    private func list() {
        print("Screens (mise run apps:render <screen>…; a group is `settings/`):\n")
        let width = Screen.all.map(\.name.count).max() ?? 0
        for screen in Screen.all {
            let layouts = Layout.allCases.filter { screen.sizes[$0] != nil }.map(\.rawValue).joined(separator: ", ")
            print(
                "  \(screen.name.padding(toLength: width, withPad: " ", startingAt: 0))  \(screen.about) (\(layouts))")
        }
    }

    private func draw(_ screen: Screen, _ layout: Layout, _ appearance: PitonKit.Appearance) async throws {
        SystemAppearance.shared.appearance = appearance
        app.asked = []
        let daemon = FixtureDaemon(screen.data)
        let store = Store(
            endpoint: .local(socket: "fixture"), client: "piton-render", device: layout.device,
            connector: Connector(liveness: Liveness()) { _ in daemon }, unsent: .memory)
        store.start()
        defer { store.stop() }
        let sessions = screen.data.sessions["sessions"]?.array?.count ?? 0
        let deadline = ContinuousClock.now + .seconds(5)
        while store.daemon == nil || !store.link.isConnected || store.sessions.count != sessions {
            let unread = await daemon.undecodable
            guard unread.isEmpty else { throw Problem.undecodable(unread) }
            guard ContinuousClock.now < deadline else { throw Problem.notConnected }
            try await Task.sleep(for: .milliseconds(5))
        }
        let content = try await screen.content(Screen.Stage(store: store, layout: layout))
        guard let size = options.size.map(ScreenSize.fixed) ?? screen.sizes[layout] else { return }
        let window = RenderWindow(
            content.environment(\.horizontalSizeClass, layout.sizeClass).pitonTheme(store.theme), size: size,
            chrome: screen.chrome)
        defer {
            window.contentView = nil
            window.close()
            app.tellKey()
        }
        ScreenElement.startDescribing()
        await settle()
        for step in screen.steps { try await perform(step) { _ in } }
        let file = "\(screen.name.replacing("/", with: "-"))-\(layout.rawValue)-\(appearance.rawValue)"
        for step in options.steps {
            try await perform(step) { name in try await save("\(file)-\(name)") }
            if let window = app.keyWindow { print("  \(step) → focus: \(Focus(in: window))") }
            for request in app.asked { print("  \(request)") }
            app.asked = []
        }
        try await save(file)
        if options.elements, let window = app.keyWindow {
            for element in await Driver(app: app).elements(in: window) { print("  \(element)") }
        }
        let unread = await daemon.undecodable
        guard unread.isEmpty else { throw Problem.undecodable(unread) }
        for type in await daemon.unanswered.sorted() {
            print("  note: the fixture daemon has no answer to \(type); the screen got a refusal")
        }
    }

    private func perform(_ step: Step, shot: (String) async throws -> Void) async throws {
        let driver = Driver(app: app)
        switch step {
        case .click(let click, let target): try await driver.click(click, target)
        case .hover(let target): try await driver.hover(target)
        case .scroll(let points, let target): try await driver.scroll(points, target)
        case .key(let sequence): try await driver.press(sequence)
        case .type(let text): try await driver.type(text)
        case .wait(let time): try await Task.sleep(for: time)
        case .shot(let name): try await shot(name)
        }
        app.tellKey()
        switch step {
        case .click, .hover, .scroll, .key, .type: await settle()
        // The screen as it is then: in the middle of an animation, say.
        case .wait, .shot: break
        }
    }

    /// Waits until the screen stops changing: its layout, its replies, and its animations. One that never stops (a
    /// spinner) is taken as it is after `limit`.
    private func settle(limit: Duration = .seconds(2)) async {
        let end = ContinuousClock.now + limit
        var last: Data?
        var same = 0
        while ContinuousClock.now < end, same < 3 {
            app.keyWindow?.layOut()
            try? await Task.sleep(for: .milliseconds(50))
            app.tellKey()
            // A pixel a point is enough to see a change, and takes a third of the time.
            let now = app.keyWindow?.picture(.points).flatMap { picture in
                picture.bitmapData.map { Data(bytes: $0, count: picture.bytesPerRow * picture.pixelsHigh) }
            }
            // A mockup's page loads in another process: it isn't in that picture.
            same = now == last && app.keyWindow?.pagesLoaded != false ? same + 1 : 0
            last = now
        }
    }

    /// Saves the window on top as `<name>.png`, and says where.
    private func save(_ name: String) async throws {
        // What the screen's sheet is over is in its picture.
        guard var window = app.keyWindow else { throw Problem.noPicture }
        while let parent = window.sheetParent { window = parent }
        let pages = await window.showPages()
        defer { for page in pages { page.removeFromSuperview() } }
        guard let png = window.picture(.pixels)?.representation(using: .png, properties: [:]) else {
            throw Problem.noPicture
        }
        let path = "\(options.out)/\(name).png"
        do {
            try png.write(to: URL(fileURLWithPath: path))
        } catch {
            throw Problem.cannotWrite(path, error.localizedDescription)
        }
        print("  \(path)")
    }

    private func fail(_ message: String) {
        FileHandle.standardError.write(Data("piton-render: \(message)\n".utf8))
    }
}
