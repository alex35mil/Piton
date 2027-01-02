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

        /// General draws Keep Mac Awake itself, once, and the rest of its panel after it; only other subsections are left.
        @Test func generalsDaemonPanelHoldsItsOtherRows() throws {
            let settings = try #require(try store().daemon?.settings)
            let places = SettingsPlaces(settings, section: .general, drawn: [Store.keepAwakeKey])
            let title = try #require(settings.first { $0.key == Store.keepAwakeKey }).place.subsection
            #expect(places.subsection(title)?.basic.map(\.key) == ["daemon.login_shell"])
            #expect(places.without(title).subsections.map(\.title) == ["Backups"])
        }

        /// What's typed is an address or says why it can't be; an empty field only waits.
        @Test func aTypedHostAddressSaysWhatsWrong() throws {
            let inUse = try #require(HostAddress(host: "mac.ts.net", port: 7357))
            var draft = HostAddressDraft(inUse)
            #expect(draft.address == inUse && draft.problem == nil)
            draft.host = " mac.ts.net "
            #expect(draft.address == inUse)
            draft.port = 7000
            #expect(draft.address != nil && draft.address != inUse)
            draft.host = "my mac"
            #expect(draft.address == nil && draft.problem != nil)
            draft.host = " "
            #expect(draft.address == nil && draft.problem == nil)
        }

        @Observable final class Shown {
            var store: Store
            init(_ store: Store) { self.store = store }
        }

        /// Another connection keeps the Settings window on its section, and its dialogs and actions are the new store's.
        @Test func anotherConnectionKeepsTheSection() async throws {
            /// What the window last drew. Read as it's drawn: a window that's never on screen runs no `onAppear` for a
            /// view made again.
            final class Drawn {
                var section: SettingsSection?
                var store: Store?

                func draws(_ section: SettingsSection, _ store: Store) {
                    self.section = section
                    self.store = store
                }
            }
            struct Probe: View {
                let section: SettingsSection
                let drawn: Drawn
                @Environment(ActionHandler.self) private var actions
                var body: some View {
                    let _ = drawn.draws(section, actions.store)
                    Color.clear
                }
            }
            struct Window: View {
                let shown: Shown
                let drawn: Drawn
                @State var selection: SettingsSelection
                var body: some View {
                    SettingsSplit(sections: settingsSections(shown.store), sidebarWidth: 215, selection: $selection) {
                        Probe(section: $0, drawn: drawn)
                    }
                    .settingsWindow(shown.store)
                }
            }
            let first = try store()
            let second = try store()
            let shown = Shown(first)
            let drawn = Drawn()
            var selection = SettingsSelection()
            selection.choose(.connection)
            let host = await show(
                Window(shown: shown, drawn: drawn, selection: selection), first, width: .regular,
                size: CGSize(width: 860, height: 800))
            #expect(drawn.section == .connection && drawn.store === first)
            drawn.section = nil
            shown.store = second
            await settle(host)
            #expect(drawn.section == .connection && drawn.store === second)
        }

        /// A widget's zones are whole subsections of its own, so a phone can move them to the widget's page.
        @Test func aWidgetsZonesAreItsOwnSubsections() throws {
            let places = SettingsPlaces(try #require(try store().daemon?.settings), section: .workspace)
            #expect(places.subsections.compactMap(\.widget) == ["context", "limits"])
            for subsection in places.subsections where subsection.widget != nil {
                #expect(subsection.basic.map(\.title) == ["Warning", "Danger"])
            }
        }
    }
#endif
