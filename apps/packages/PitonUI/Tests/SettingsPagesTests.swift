#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// Choosing a section leads to its first page, the section shown now included: the container starts its stack over.
    @Test func choosingASectionIsANewVisit() {
        var selection = SettingsSelection()
        selection.choose(.appearance)
        let first = selection
        #expect(selection.section == .appearance)
        selection.choose(.appearance)
        #expect(selection.section == .appearance && selection != first)
    }

    /// The live level says when a timed Debug ends and the level after it; one that stays says nothing.
    @Test @MainActor func aTimedDebugSaysWhenItEnds() throws {
        let deadline = Date(timeIntervalSince1970: 1_800_000_000)
        let timed = LoggingPolicy.debug(expiration: .until(unixMS: 1_800_000_000_000))
        let time = deadline.formatted(date: .omitted, time: .shortened)
        #expect(LoggingLevelRow.status(timed, returnsTo: .info) == "Back to Info at \(time)")
        #expect(LoggingLevelRow.status(timed, returnsTo: .debug) == "Back to Debug at \(time)")
        #expect(LoggingLevelRow.status(.info, returnsTo: .debug) == nil)
        #expect(LoggingLevelRow.status(.debug(expiration: .manual), returnsTo: .info) == nil)
    }

    /// The settings pages on the host's state from the protocol fixture.
    @MainActor
    @Suite(.serialized)
    struct SettingsPagesTests {
        /// A store that has the fixture's state, as if the host had sent it.
        private func store() throws -> Store {
            let fixture = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                .appending(path: "../../PitonKit/Tests/Fixtures/daemon.json")
            guard case .daemon(let state) = try JSONDecoder().decode(Incoming.self, from: Data(contentsOf: fixture))
            else {
                Issue.record("not a daemon line")
                throw CancellationError()
            }
            let store = Store(
                endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                unsent: .memory)
            store.daemon = state
            return store
        }

        private func show(_ view: some View, _ store: Store, width: UserInterfaceSizeClass, size: CGSize) async
            -> NSHostingView<AnyView>
        {
            let host = NSHostingView(
                rootView: AnyView(
                    view.environment(\.horizontalSizeClass, width).environment(ActionHandler(store: store))
                        // The fixture's dark palette: Midnight.
                        .environment(\.theme, Theme(store.theme ?? Theme.builtIn, appearance: .dark))))
            host.frame = CGRect(origin: .zero, size: size)
            let window = NSWindow(contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            await settle(host)
            return host
        }

        private func settle(_ view: NSView) async {
            for _ in 0..<12 {
                view.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        @Observable final class Opened {
            var page = true
            /// Where each page's content found itself, and how the pushed one goes back.
            @ObservationIgnored var places: [String: PagePlace] = [:]
            @ObservationIgnored var back: DismissAction?
        }

        private struct Probe: View {
            let name: String
            let opened: Opened
            @Environment(\.pagePlace) private var place
            @Environment(\.dismiss) private var dismiss

            var body: some View {
                Text(name).onAppear {
                    opened.places[name] = place
                    if place == .pushed { opened.back = dismiss }
                }
            }
        }

        /// The Mac's window has no bar for the system's back button: a pushed page knows it is one, to draw its own, and
        /// what that runs goes back to the first page.
        @Test func aPushedPageHasAWayBack() async throws {
            struct Root: View {
                @Bindable var opened: Opened

                var body: some View {
                    NavigationStack {
                        PitonPage("First") { Probe(name: "first", opened: opened) }
                            .navigationDestination(isPresented: $opened.page) {
                                PitonPage("Second") { Probe(name: "second", opened: opened) }.pushedPage()
                            }
                    }
                }
            }
            let store = try store()
            let opened = Opened()
            let host = await show(
                Root(opened: opened), store, width: .regular, size: CGSize(width: 645, height: 400))
            #expect(opened.places == ["first": .root, "second": .pushed])
            let back = try #require(opened.back)
            back()
            await settle(host)
            #expect(!opened.page)
        }

        /// General draws Keep Mac Awake itself, once, and the rest of its panel after it; nothing is left for a second one.
        @Test func generalsDaemonPanelHoldsItsOtherRows() throws {
            let settings = try #require(try store().daemon?.settings)
            let places = SettingsPlaces(settings, section: .general, drawn: [Store.keepAwakeKey])
            let title = try #require(settings.first { $0.key == Store.keepAwakeKey }).place.subsection
            #expect(places.subsection(title)?.basic.map(\.key) == ["daemon.login_shell"])
            #expect(places.without(title).subsections.isEmpty)
        }

        /// Only another address, with a host in it, can be saved.
        @Test func aHostAddressIsSavedOnceItChanges() {
            func changes(_ host: String, _ port: Int) -> Bool {
                HostAddressDraft(host: host, port: port).changes(host: "mac.ts.net", port: 7357)
            }
            #expect(!changes("mac.ts.net", 7357) && !changes(" mac.ts.net ", 7357) && !changes(" ", 7000))
            #expect(changes("mac.ts.net", 7000) && changes("other.ts.net", 7357))
        }

        /// A widget's zones are whole subsections of its own, so a phone can move them to the widget's page.
        @Test func aWidgetsZonesAreItsOwnSubsections() throws {
            let places = SettingsPlaces(try #require(try store().daemon?.settings), section: .workspace)
            #expect(places.subsections.compactMap(\.widget) == ["context", "limits"])
            for subsection in places.subsections where subsection.widget != nil {
                #expect(subsection.basic.map(\.title) == ["Warning", "Danger"])
            }
        }

        /// Pictures of the real pages, for a look by eye: written only when asked for.
        @Test(.enabled(if: ProcessInfo.processInfo.environment["PITON_SETTING_SHOTS"] != nil))
        func pictures() async throws {
            let folder = URL(fileURLWithPath: ProcessInfo.processInfo.environment["PITON_SETTING_SHOTS"]!)
            let store = try store()
            let phone = CGSize(width: 390, height: 1500)
            let mac = CGSize(width: 860, height: 1200)
            func area(_ title: String) -> some View {
                NavigationStack { TokenAreaPage(store: store, area: title, shown: .constant(nil)).pushedPage() }
            }
            let window = SettingsSplit(sections: settingsSections(store), sidebarWidth: 215) { _ in
                ThemeSettings(store: store)
            }
            func page(_ section: SettingsSection) -> some View {
                NavigationStack {
                    SettingsPage(
                        section: section, store: store,
                        connection: .mac(role: .host, hostAddress: "", change: {}))
                }
            }
            // Behind the Advanced fold.
            let verbs = try #require(store.daemon?.setting(.host, "workspace.runs.verbs.custom"))
            let pairs = PitonPage("Run Verbs") { PitonSection { SettingEditor(store: store, setting: verbs) } }
            let limits = EditorRow<EmptyView>(
                id: "limits", text: "Limits", description: "The account's 5-hour and weekly limits", name: .badge,
                details: AnyView(WidgetSettings(store: store, section: .workspace, widget: .limits)), remove: {})
            let command = try #require(store.daemon?.setting(.host, "pi.args"))
            let commands = PitonPage("Pi") {
                PitonSection("Command") { GenericSettingRow(store: store, setting: command) }
            }
            let widget = EditorRow<EmptyView>(
                id: "work", text: "Work", description: "The tracker item, its plan, and its pull requests",
                name: .badge,
                trailing: .selects([
                    SettingSelect(
                        title: "Starts", selection: .constant(true),
                        options: [
                            SelectOption(value: false, title: "Default"), SelectOption(value: true, title: "Extended"),
                        ])
                ]), remove: {})
            let pair = EditorRow<EmptyView>(
                id: "0", text: "Brewing coffee", name: .pair(second: "Brewed coffee", change: { _, _ in true }),
                remove: {})
            // A widget's row lifted halfway to the next one's place.
            let order = ["Limits", "Work", "Diff"]
            let reorder = RowReorder()
            for id in order { reorder.measured(id, height: 44) }
            reorder.drag("Limits", by: 30)
            let dragged = PitonPage("Widgets") {
                PitonSection {
                    ForEach(order, id: \.self) { id in
                        HStack(spacing: 0) {
                            RowReorderHandle(
                                reorder: reorder, id: id, title: id, order: order, save: { _ in true }
                            )
                            .padding(.leading, 12)
                            PitonSettingRow(id, trailing: .page(nil) { AnyView(EmptyView()) })
                        }
                        .reordered(id, in: order, by: reorder)
                    }
                }
            }
            let shots: [(String, AnyView, UserInterfaceSizeClass, CGSize)] = [
                (
                    "dragged-phone", AnyView(NavigationStack { dragged }), .compact, CGSize(width: 390, height: 300)
                ),
                ("workspace-phone", AnyView(page(.workspace)), .compact, CGSize(width: 390, height: 900)),
                ("workspace-mac", AnyView(page(.workspace)), .regular, CGSize(width: 645, height: 1000)),
                ("general-mac", AnyView(page(.general)), .regular, CGSize(width: 645, height: 520)),
                ("workflows-mac", AnyView(page(.workflows)), .regular, CGSize(width: 645, height: 520)),
                ("workflows-phone", AnyView(page(.workflows)), .compact, CGSize(width: 390, height: 600)),
                (
                    "limits-phone", AnyView(NavigationStack { EditorEntryPage(row: limits) }), .compact,
                    CGSize(width: 390, height: 600)
                ),
                (
                    "address-phone",
                    AnyView(
                        NavigationStack {
                            HostAddressPage(host: .constant("alex-mac.tail1234.ts.net"), port: .constant(7357))
                        }), .compact,
                    CGSize(width: 390, height: 500)
                ),
                (
                    "connection-phone",
                    AnyView(
                        NavigationStack {
                            ConnectionSettings(
                                store: store,
                                place: .device(host: .constant("alex-mac.tail1234.ts.net"), port: .constant(7357)))
                        }), .compact,
                    CGSize(width: 390, height: 700)
                ),
                (
                    "address-regular",
                    AnyView(
                        NavigationStack {
                            PitonPage("Connection") {
                                HostAddressSection(host: .constant("alex-mac.tail1234.ts.net"), port: .constant(7357))
                            }
                        }), .regular,
                    CGSize(width: 645, height: 320)
                ),
                ("command-mac", AnyView(NavigationStack { commands }), .regular, CGSize(width: 645, height: 200)),
                ("command-phone", AnyView(NavigationStack { commands }), .compact, CGSize(width: 390, height: 200)),
                ("verbs-mac", AnyView(NavigationStack { pairs }), .regular, CGSize(width: 645, height: 300)),
                (
                    "widget-phone", AnyView(NavigationStack { EditorEntryPage(row: widget) }), .compact,
                    CGSize(width: 390, height: 700)
                ),
                (
                    "verb-phone", AnyView(NavigationStack { EditorEntryPage(row: pair) }), .compact,
                    CGSize(width: 390, height: 500)
                ),
                ("theme-phone", AnyView(NavigationStack { ThemeSettings(store: store) }), .compact, phone),
                ("theme-mac", AnyView(window), .regular, mac),
                (
                    "sessions-phone",
                    AnyView(
                        NavigationStack {
                            SettingsPage(
                                section: .sessions, store: store,
                                connection: .mac(role: .host, hostAddress: "", change: {}))
                        }),
                    .compact, phone
                ),
                (
                    "sessions-mac",
                    AnyView(
                        NavigationStack {
                            SettingsPage(
                                section: .sessions, store: store,
                                connection: .mac(role: .host, hostAddress: "", change: {}))
                        }),
                    .regular, CGSize(width: 645, height: 1500)
                ),
                ("text-mac", AnyView(area("Text")), .regular, CGSize(width: 645, height: 700)),
                ("controls-mac", AnyView(area("Controls")), .regular, CGSize(width: 645, height: 700)),
                (
                    "keyboard-mac", AnyView(NavigationStack { KeyboardSettings(store: store) }), .regular,
                    CGSize(width: 645, height: 700)
                ),
                ("colors-phone", AnyView(area("Role Colors")), .compact, CGSize(width: 390, height: 844)),
                ("colors-mac", AnyView(area("Role Colors")), .regular, CGSize(width: 645, height: 800)),
            ]
            for (name, view, width, size) in shots {
                let host = await show(view, store, width: width, size: size)
                let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                host.cacheDisplay(in: host.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: folder.appending(path: "\(name).png"))
            }
        }
    }
#endif
