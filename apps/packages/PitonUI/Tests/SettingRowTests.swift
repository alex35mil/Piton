#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    extension NSHostingView {
        /// The width the content takes when it's offered `width`.
        fileprivate func sizeThatFits(in width: CGFloat) -> CGFloat {
            NSHostingController(rootView: rootView).sizeThatFits(in: CGSize(width: width, height: 100)).width
        }
    }

    /// A settings row at each width: a wide control leaves a compact row for the setting's page; a switch stays.
    @MainActor
    struct SettingRowTests {
        /// What the rows drew, by name.
        final class Drawn {
            var names: Set<String> = []
        }

        @Observable final class Model {
            var value = "first"
        }

        /// A control that says it was drawn, and where.
        struct Probe: View {
            let name: String
            let drawn: Drawn
            @Environment(\.settingControlPlace) private var place

            var body: some View {
                let _ = drawn.names.insert("\(name).\(place)")
                Color.red.frame(width: 40, height: 20)
            }
        }

        private let actions = ActionHandler(
            store: Store(
                endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .iphone,
                unsent: .memory))

        private func show(_ view: some View, width: UserInterfaceSizeClass) async -> NSHostingView<AnyView> {
            let host = NSHostingView(
                rootView: AnyView(
                    NavigationStack { view }
                        .environment(\.horizontalSizeClass, width)
                        .environment(actions)))
            host.frame = CGRect(x: 0, y: 0, width: 390, height: 700)
            let window = NSWindow(contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            await settle(host)
            return host
        }

        private func settle(_ view: NSView) async {
            for _ in 0..<10 {
                view.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        private func wide(_ drawn: Drawn) -> PitonSettingRow<Probe, Probe> {
            PitonSettingRow(
                "Wide", description: "What it does.",
                trailing: .wide(Probe(name: "wide", drawn: drawn), value: .text("12 pt")),
                scope: SettingRowScope(
                    icon: { Probe(name: "icon", drawn: drawn) },
                    sections: { AnyView(Probe(name: "sections", drawn: drawn)) }))
        }

        @Test func aRegularPageDrawsTheControlAndTheScopeOnTheRow() async {
            let drawn = Drawn()
            _ = await show(PitonPage("Page") { PitonSection { wide(drawn) } }, width: .regular)
            #expect(drawn.names == ["wide.row", "icon.row"])
        }

        @Test func aCompactPageLeavesAWideControlToTheSettingsPage() async {
            let drawn = Drawn()
            let row = wide(drawn)
            _ = await show(PitonPage("Page") { PitonSection { row } }, width: .compact)
            #expect(drawn.names.isEmpty)
            guard case .settingPage = row.compactTap else {
                Issue.record("a tap opens the setting's page")
                return
            }
            _ = await show(SettingPage(row: row), width: .compact)
            #expect(drawn.names == ["wide.page", "sections.row"])
        }

        @Test func aCompactRowKeepsAControlThatFits() async {
            let drawn = Drawn()
            let plain = PitonSettingRow("Switch", trailing: .control(Probe(name: "switch", drawn: drawn)))
            _ = await show(PitonPage("Page") { PitonSection { plain } }, width: .compact)
            #expect(drawn.names == ["switch.row"])
            guard case .nothing = plain.compactTap else {
                Issue.record("nothing more to show, so nothing to open")
                return
            }
            let described = PitonSettingRow(
                "Switch", description: "What it does.", trailing: .control(Probe(name: "switch", drawn: drawn)))
            guard case .settingPage = described.compactTap else {
                Issue.record("its description is on its page")
                return
            }
        }

        /// A select at its default has nothing to move, so nothing for a page: the row opens none. Once a file sets it,
        /// the page offers where it applies and Reset.
        @Test func aControlAtItsDefaultOpensNoPage() {
            func row(_ location: SettingLocation) -> PitonSettingRow<EmptyView, SettingReachMenu> {
                let setting = Setting(
                    key: "appearance.theme", scope: .client, value: .string("x"), location: location, valueType: .text,
                    applies: .live, editable: true,
                    place: SettingPlace(section: .theme, subsection: "Colors", advanced: false), title: "Theme",
                    description: nil, warning: nil)
                return PitonSettingRow(setting, store: actions.store, trailing: .control(EmptyView()))
            }
            guard case .nothing = row(.devices(sections: [:], section: nil)).compactTap else {
                Issue.record("nothing to show while the default applies")
                return
            }
            guard case .settingPage = row(.devices(sections: [.default: .string("x")], section: .default)).compactTap
            else {
                Issue.record("a value that's set can be moved or reset")
                return
            }
        }

        /// A segmented control keeps its size on a row and fills a setting's page.
        @Test func aControlFixedOnTheRowFillsThePage() async {
            func width(_ place: SettingControlPlace) -> CGFloat {
                let host = NSHostingView(
                    rootView: PitonSegmented(selection: .constant(1), options: [(1, "One"), (2, "Two")])
                        .fixedSizeOnRow()
                        .environment(\.settingControlPlace, place))
                return host.sizeThatFits(in: 350)
            }
            #expect(width(.row) < 200)
            #expect(width(.page) == 350)
        }

        /// A token's length says its unit on a compact row; an expression and a plain number show as written.
        @Test func aTokensLengthSaysItsUnit() {
            func summary(_ type: TokenType, _ value: JSON) -> String? {
                let control = TokenControl(label: "Token", type: type, value: value, resolved: nil, save: { _ in })
                guard case .wide(_, .text(let text)) = control.trailing else { return nil }
                return text
            }
            let points = TokenType.length(SettingAmount(min: 0, max: nil, step: 1, unit: "pt"))
            #expect(summary(points, .number(5)) == "5 pt")
            #expect(summary(points, .string("{space.m}")) == "{space.m}")
            #expect(summary(.number(SettingAmount(min: 0, max: 1, step: 0.05)), .number(0.6)) == "0.6")
        }

        /// A dialog's rows aren't on a page: they stay regular on a phone.
        @Test func aRowOutsideAPageStaysRegular() async {
            let drawn = Drawn()
            _ = await show(PitonSection { wide(drawn) }, width: .compact)
            #expect(drawn.names.contains("wide.row"))
        }

        /// A pushed page follows the settings as they change, though the row that pushed it is covered.
        @Test func aPushedPageFollowsItsRow() async {
            struct Pushed: View {
                let model: Model
                let drawn: Drawn
                @State private var opened = true

                var body: some View {
                    let row = PitonSettingRow(
                        "Row", description: "More.",
                        trailing: .wide(
                            Probe(name: model.value, drawn: drawn), value: .text(model.value)))
                    row.navigationDestination(isPresented: $opened) { SettingPage(row: row) }
                }
            }
            let model = Model()
            let drawn = Drawn()
            let host = await show(Pushed(model: model, drawn: drawn), width: .compact)
            #expect(drawn.names.contains("first.page"))
            model.value = "second"
            await settle(host)
            #expect(drawn.names.contains("second.page"))
        }

        /// A compact row shows a select's value and opens a page, even with nothing else to show there: its options are
        /// on it. A tap on the chosen one changes nothing.
        @Test func aSelectsOptionsAreOnItsPage() {
            var chosen = 1
            let select = SettingSelect(
                selection: Binding(get: { chosen }, set: { chosen = $0 }), options: [(1, "One"), (2, "Two")])
            #expect(select.label == "One" && select.options.map(\.chosen) == [true, false])
            let row = PitonSettingRow("Select", trailing: SettingTrailing<EmptyView>.select(select))
            guard case .settingPage = row.compactTap else {
                Issue.record("a tap opens the page of options")
                return
            }
            select.options[1].choose()
            #expect(chosen == 2)
        }

        @Observable final class Pages {
            var warned = false
            var opened = true
            var name = "first"
        }

        /// Choosing a theme can add a warning's row above its own: the page of themes stays open.
        @Test func aRowAppearingAboveKeepsAPageOpen() async {
            struct Root: View {
                @Bindable var model: Pages

                var body: some View {
                    PitonPage("Page") {
                        PitonSection {
                            if model.warned { PitonSettingRow("Hard to Read") }
                            Text("row").navigationDestination(isPresented: $model.opened) { Text("page") }
                        }
                    }
                }
            }
            let model = Pages()
            let host = await show(Root(model: model), width: .compact)
            #expect(model.opened)
            model.warned = true
            await settle(host)
            #expect(model.opened, "still open")
        }

        /// A new entry's choice is kept by the list's editor, two pages below: the entry's page shows it change.
        @Test func aPageTwoLevelsUpFollowsTheEditor() async {
            struct Root: View {
                let model: Pages
                let drawn: Drawn

                var body: some View {
                    let name = model.name
                    Text("root").navigationDestination(isPresented: .constant(true)) {
                        Text("list").navigationDestination(isPresented: .constant(true)) {
                            Probe(name: name, drawn: drawn)
                        }
                    }
                }
            }
            let model = Pages()
            let drawn = Drawn()
            let host = await show(Root(model: model, drawn: drawn), width: .compact)
            await settle(host)
            #expect(drawn.names.contains("first.row"))
            model.name = "second"
            await settle(host)
            #expect(drawn.names.contains("second.row"))
        }

        @Observable final class Stack {
            var entries = ["old"]
            var listShown = true
            var entryShown = true
            var dismissEntry: DismissAction?
        }

        /// Renaming an entry replaces its row, which closes its page; the page's own dismissal after it must not close
        /// the list's page too.
        @Test func renamingAnEntryGoesBackToTheListOnly() async {
            struct Entry: View {
                let model: Stack
                @Environment(\.dismiss) private var dismiss

                var body: some View {
                    Text("entry").onAppear { model.dismissEntry = dismiss }
                }
            }
            struct Row: View {
                let model: Stack
                let name: String

                var body: some View {
                    Text(name).navigationDestination(
                        isPresented: Binding(
                            get: { name == "old" && model.entryShown }, set: { model.entryShown = $0 })
                    ) { Entry(model: model) }
                }
            }
            struct Root: View {
                @Bindable var model: Stack

                var body: some View {
                    Text("root").navigationDestination(isPresented: $model.listShown) {
                        VStack { ForEach(model.entries, id: \.self) { Row(model: model, name: $0) } }
                    }
                }
            }
            let model = Stack()
            let host = await show(Root(model: model), width: .compact)
            await settle(host)
            guard let dismiss = model.dismissEntry else {
                Issue.record("the entry's page is shown")
                return
            }
            model.entries = ["new"]
            await settle(host)
            dismiss()
            await settle(host)
            #expect(model.listShown, "the list's page stays")
        }

        /// Pictures of the compact pages, for a look by eye: written only when asked for.
        @Test(.enabled(if: ProcessInfo.processInfo.environment["PITON_SETTING_SHOTS"] != nil))
        func pictures() async throws {
            let folder = URL(fileURLWithPath: ProcessInfo.processInfo.environment["PITON_SETTING_SHOTS"]!)
            let long = "How wide the conversation gets before it stops growing with the window, in points."
            let column = PitonSettingRow(
                "Column Width", description: long, notes: [.restartPending],
                trailing: .wide(
                    PitonStepper("Column Width", value: .constant(760), in: 400...1200, unit: "pt"),
                    value: .text("760 pt")), reset: SettingReset {}, scope: scope)
            let color = PitonSettingRow(
                "Accent", description: long,
                trailing: .wide(
                    PitonColorWell(value: "#7AA2F7", resolved: nil) { _ in }, value: .color("#7AA2F7", .blue)),
                scope: scope)
            let editor = PitonListEditor<EmptyView, EmptyView>(
                "Paths", description: "Each rule gives one folder an access level.",
                rows: ["~/Library/Caches/tool", "~/Projects/a-rather-long-folder-name/with/more", "/opt"].map {
                    EditorRow(
                        id: $0, text: $0, value: "Read", muted: $0 == "/opt", remove: {})
                },
                add: .draft(placeholder: "Path", commit: { _ in }, cancel: {}), scoped: false
            )
            let page = PitonPage("Workspace", lead: "What the session list and a session show.") {
                PitonSection("Layout", caption: "config.client.toml") {
                    column
                    color
                    PitonSettingRow(
                        "Pressed Opacity",
                        trailing: .wide(
                            PitonStepper(
                                "Pressed Opacity", value: .constant(0.65),
                                amount: SettingAmount(min: 0, max: 1, step: 0.05)),
                            value: .text("0.65")))
                    PitonSettingRow(
                        "Keep Mac Awake", description: long, status: "Will stay awake while sessions run",
                        trailing: .control(
                            Toggle("On", isOn: .constant(true)).labelsHidden().toggleStyle(PitonToggle())))
                    PitonSettingRow(
                        "Theme",
                        trailing: SettingTrailing<EmptyView>.select(
                            SettingSelect(selection: .constant(1), options: [(1, "Midnight")])))
                    PitonSettingRow(
                        "A Setting With a Long Title", description: long,
                        notes: [.warning("tailscale is enabled but isn't installed on this host")],
                        trailing: .wide(
                            PitonTextField("", text: .constant("")), value: .text("/opt/homebrew/bin/tailscale")))
                    editor
                    PitonSettingRow("Version", value: "0.4.2")
                } advanced: {
                    PitonSettingRow("One", value: "1")
                    PitonSettingRow("Two", value: "2")
                }
            }
            let shots: [(String, AnyView, UserInterfaceSizeClass)] = [
                ("page", AnyView(page), .compact), ("page-regular", AnyView(page), .regular),
                ("setting", AnyView(SettingPage(row: column)), .compact),
                ("color", AnyView(SettingPage(row: color)), .compact),
                (
                    "select",
                    AnyView(
                        SettingPage(
                            row: PitonSettingRow<EmptyView, Image>(
                                "Profile", description: "What a sandboxed session may do.",
                                trailing: .select(Self.profile), reset: SettingReset {}, scope: scope))), .compact
                ),
                (
                    "entry",
                    AnyView(
                        EditorEntryPage(
                            row: EditorRow<Image>(
                                id: "a", text: "~/Library/Caches/tool", selects: [Self.profile], scope: scope,
                                rename: { _ in true }, remove: {}))), .compact
                ),
                ("list", AnyView(ListEditorPage(editor: editor)), .compact),
                (
                    "add",
                    AnyView(
                        EditorChoicePage(
                            title: "Add to Presets",
                            entries: [
                                MenuEntry(
                                    id: "node", title: "node", description: "npm, pnpm, bun, and Yarn caches", run: {}),
                                MenuEntry(
                                    id: "swift", title: "swift",
                                    description: "SwiftPM's caches, clang's module cache, Xcode's DerivedData", run: {}),
                            ])), .compact
                ),
                (
                    "preset",
                    AnyView(
                        EditorEntryPage(
                            row: EditorRow<Image>(
                                id: "mise", text: "mise",
                                description: "mise's cache and install bookkeeping, never its installed tools",
                                name: .badge, scope: scope, remove: {}))), .compact
                ),
            ]
            for (name, view, width) in shots {
                let host = await show(view, width: width)
                if width == .regular {
                    // The Mac's page beside its sidebar.
                    host.window?.setContentSize(CGSize(width: 645, height: 900))
                    host.setFrameSize(CGSize(width: 645, height: 900))
                }
                await settle(host)
                let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                host.cacheDisplay(in: host.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: folder.appending(path: "\(name).png"))
            }
        }

        private static let profile = SettingSelect(
            selection: .constant("standard"),
            options: [
                SelectOption(
                    value: "strict", title: "Strict",
                    description: "Only the project's own files, and no network but what a rule opens for it."),
                SelectOption(value: "standard", title: "Standard", description: "The project's files and the network."),
                SelectOption(value: "open", title: "Open"),
            ])

        private var scope: SettingRowScope<Image> {
            SettingRowScope(
                icon: { Image(systemName: "globe") },
                sections: {
                    AnyView(
                        PitonSection("Applies To") {
                            PitonSettingRow(
                                "All Devices", status: "Same on every device", symbol: .system("macbook.and.iphone"),
                                trailing: .choice(chosen: true) {})
                            PitonSettingRow(
                                "iPhone", symbol: .system("iphone"), trailing: .choice(chosen: false) {})
                        })
                })
        }
    }
#endif
