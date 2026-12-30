#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// The Environment widget's MCP servers: how tall each form is says what it shows. For a look: `mise run apps:render widgets/`.
    @MainActor
    struct EnvironmentWidgetTests {
        private let actions = ActionHandler(
            store: Store(
                endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                unsent: .memory))

        private func environment(_ servers: String) throws -> SessionContext.Environment {
            let json = """
                {"runtime":{"kind":"sandbox","profile":"default","presets":["rust","pi-claude-code"]},
                 "clients":[{"kind":"app","device":"mac","name":"Studio"},{"kind":"app","device":"iphone"}],
                 "fnox":{"state":"on","secrets":[]},"mcp":[\(servers)]}
                """
            return try JSONDecoder().decode(SessionContext.Environment.self, from: Data(json.utf8))
        }

        private func connected(_ name: String) -> String {
            #"{"name":"\#(name)","state":{"kind":"connected","tools":7}}"#
        }
        private func failed(_ name: String) -> String {
            #"{"name":"\#(name)","state":{"kind":"failed","details":"The server didn't answer within 60 seconds. Piton keeps trying.","error":"MCP request timed out after 60000ms"}}"#
        }
        private let signIn = #"{"name":"slack","state":{"kind":"needs_sign_in","by_provider":false}}"#
        private let off = #"{"name":"old-notes","state":{"kind":"off"}}"#

        private func show(
            _ environment: SessionContext.Environment, extended: Bool
        ) async -> NSHostingView<AnyView> {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            let host = NSHostingView(
                rootView: AnyView(
                    EnvironmentWidget(environment: environment, act: { _, _ in }, extended: .constant(extended))
                        .frame(width: 300)
                        .padding(12)
                        .background(theme.base)
                        .environment(\.theme, theme)
                        .environment(actions)))
            let window = NSWindow(
                contentRect: CGRect(x: 0, y: 0, width: 324, height: 700), styleMask: [.titled], backing: .buffered,
                defer: false)
            window.isReleasedWhenClosed = false
            window.appearance = NSAppearance(named: .darkAqua)
            window.contentView = host
            for _ in 0..<5 {
                host.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
            host.frame.size = host.fittingSize
            host.layoutSubtreeIfNeeded()
            return host
        }

        /// "+ 1 more" would take the place of the one it stands for.
        @Test func moreNeverStandsForOneServer() {
            #expect((0...6).map { McpProblemRows.rows(broken: $0) } == [0, 1, 2, 3, 2, 2, 2])
        }

        @Test func theDefaultFormAddsARowForEachBrokenServerThenACount() async throws {
            let fine = await show(try environment(connected("piton")), extended: false).fittingSize.height
            let one = await show(try environment(failed("github")), extended: false).fittingSize.height
            let two = await show(try environment([failed("github"), signIn].joined(separator: ",")), extended: false)
                .fittingSize.height
            let three = await show(
                try environment([failed("a"), failed("b"), signIn].joined(separator: ",")), extended: false
            ).fittingSize.height
            let four = await show(
                try environment([failed("a"), failed("b"), failed("c"), signIn].joined(separator: ",")),
                extended: false
            ).fittingSize.height
            #expect(one > fine)
            #expect(abs((two - one) - (one - fine)) < 1, "a second broken server is one more row")
            #expect(abs((three - two) - (two - one)) < 1, "and so is a third")
            #expect(four > two && four - two < (two - one) * 1.2, "the rest are one line")
        }

        @Test func theExtendedFormAddsABoxForEachBrokenServerOnly() async throws {
            let off = await show(try environment([connected("piton"), off].joined(separator: ",")), extended: true)
                .fittingSize.height
            let fine = await show(try environment(connected("piton")), extended: true).fittingSize.height
            let broken = await show(try environment(failed("github")), extended: true).fittingSize.height
            #expect(abs(off - fine) < 1, "a server that's off is a chip on the same line")
            #expect(broken > fine + 60)
        }

        /// Takes a click although its window isn't the key one, as no test's window is.
        private final class FirstMouseHost: NSHostingView<AnyView> {
            override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        }

        @Observable final class Clicked {
            var extended = false
            var acts: [McpServerAction] = []
        }

        struct Clickable: View {
            let environment: SessionContext.Environment
            @Bindable var clicked: Clicked

            var body: some View {
                EnvironmentWidget(
                    environment: environment, act: { _, action in clicked.acts.append(action) },
                    extended: $clicked.extended
                )
                .frame(width: 300)
            }
        }

        /// Clicks at `x`, `y` from the widget's top-leading corner, as the window gets it from the mouse.
        private func click(_ host: NSView, x: CGFloat, y: CGFloat) async throws {
            let window = try #require(host.window)
            let point = host.convert(CGPoint(x: x, y: host.isFlipped ? y : host.bounds.height - y), to: nil)
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                let event = try #require(
                    NSEvent.mouseEvent(
                        with: type, location: point, modifierFlags: [],
                        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                        context: nil, eventNumber: 0, clickCount: 1, pressure: type == .leftMouseDown ? 1 : 0))
                // Down and up without a pause: another test's click must not come between them.
                window.sendEvent(event)
            }
            try await Task.sleep(for: .milliseconds(400))
        }

        /// `view` in a window that takes clicks.
        private func clickable(_ view: some View) async throws -> NSView {
            let host = FirstMouseHost(
                rootView: AnyView(
                    view.environment(\.theme, Theme(Theme.builtIn, appearance: .dark)).environment(actions)))
            host.frame.size = host.fittingSize
            let window = NSWindow(contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            // SwiftUI's gestures need a window that's on: far off every screen, and transparent.
            window.alphaValue = 0
            window.setFrameOrigin(CGPoint(x: -30_000, y: -30_000))
            window.orderBack(nil)
            try await Task.sleep(for: .milliseconds(200))
            return host
        }

        struct CutRow: View {
            @Bindable var clicked: Clicked

            var body: some View {
                PitonWidget(title: "Work", extended: $clicked.extended) {
                    PitonWidgetRow(String(repeating: "a-branch-with-a-long-name-", count: 4)) { EmptyView() }
                }
                .frame(width: 300)
            }
        }

        /// A cut label's click would show its tooltip; in a collapsed widget it's the widget's.
        @Test func aClickOnACutLabelExtends() async throws {
            let clicked = Clicked()
            let host = try await clickable(CutRow(clicked: clicked))
            defer { host.window?.orderOut(nil) }
            try await click(host, x: 100, y: host.bounds.height - 22)
            #expect(clicked.extended)
        }

        @Observable final class Opened {
            var count = 0
        }

        struct SessionRow: View {
            let opened: Opened

            var body: some View {
                // A page `Browser` never opens: the test mustn't reach the user's browser.
                PitonWidgetRow("#500", link: .inside(open: { opened.count += 1 }, page: "test:page")) {
                    PitonChip("Ready")
                }
                .frame(width: 300)
            }
        }

        /// A row that opens in Piton: a click anywhere on it does, also on its chip, but on its arrow, which is the page's.
        @Test func aRowOpensInPitonButForItsArrow() async throws {
            let opened = Opened()
            let host = try await clickable(SessionRow(opened: opened))
            defer { host.window?.orderOut(nil) }
            let middle = host.bounds.height / 2
            try await click(host, x: 30, y: middle)
            #expect(opened.count == 1)
            try await click(host, x: 240, y: middle)
            #expect(opened.count == 2, "its chip")
            for x in [274, 296] as [CGFloat] {
                try await click(host, x: x, y: middle)
                #expect(opened.count == 2, "the arrow, to the row's edge: at \(x) of \(host.bounds.width)")
            }
        }

        /// A click on a tag or a row extends the widget; one on a row's button only acts.
        @Test func aClickExtendsExceptOnAButton() async throws {
            let clicked = Clicked()
            let host = try await clickable(Clickable(environment: try environment(failed("github")), clicked: clicked))
            defer { host.window?.orderOut(nil) }
            let collapsed = host.fittingSize.height
            let row = host.bounds.height - 22

            try await click(host, x: 255, y: row)
            #expect(clicked.acts == [.reconnect])
            #expect(!clicked.extended, "the button's click is its own")
            try await click(host, x: 60, y: row)
            #expect(clicked.extended, "a row extends")
            // The expanded form consumes the click itself. The binding can change before the next
            // layout, so check both transitions and drive layout throughout the observation window.
            host.layoutSubtreeIfNeeded()
            try #require(host.fittingSize.height > collapsed)
            clicked.extended = false
            for _ in 0..<10 {
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(40))
            }
            try #require(abs(host.fittingSize.height - collapsed) < 1)
            try #require(abs(host.bounds.height - collapsed) < 1, "the window fits the collapsed form again")
            try await click(host, x: 50, y: 62)
            #expect(clicked.extended, "and so does a tag")
            #expect(clicked.acts == [.reconnect])
        }

        @Test func onlyAnAppOnTheDaemonsMacOpensItsFile() {
            #expect(McpFileEntry(endpoint: .remote(url: URL(string: "ws://mini:1")!)) == .copyPath)
            #expect(McpFileEntry(endpoint: .local(socket: "/tmp/s")) == .open)
        }

        @Test func tagsShareTheRoomLeft() {
            #expect(PitonFillRow.widths([60, 20, 40], room: 150) == [70, 30, 50])
            #expect(PitonFillRow.widths([60, 20, 40], room: 60) == [30, 10, 20])
        }
    }
#endif
