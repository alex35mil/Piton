#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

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
                    applies: .live,
                    place: SettingPlace(section: .appearance, subsection: "Theme", advanced: false), title: "Theme",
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
    }
#endif
