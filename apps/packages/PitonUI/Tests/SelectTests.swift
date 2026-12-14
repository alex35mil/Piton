#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    @MainActor
    struct SelectTests {
        private func layout(_ view: NSView) async {
            for _ in 0..<5 {
                view.layoutSubtreeIfNeeded()
                await Task.yield()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        @Test(arguments: [PitonMenuList.MenuSearch.always, .never])
        func keyboardMenuTracksItsControlAndHonorsTabSearch(_ search: PitonMenuList.MenuSearch) async throws {
            let actions = ActionHandler(
                store: Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    unsent: .memory))
            // Deliberately cross the ordinary six-row threshold in both directions.
            let rows = (1...(search == .always ? 1 : 7)).map { SelectOption(value: $0, title: "Choice \($0)") }
            func select(opening: Int, inset: CGFloat) -> some View {
                PitonSelect(
                    selection: .constant(1), options: .tabs([("Main", rows), ("Reviewer", rows)], search: search),
                    label: .text("Choice 1"), opening: opening
                )
                .padding(.leading, inset)
                .frame(width: 600, height: 500, alignment: .bottomLeading)
                .environment(actions)
            }

            let host = NSHostingView(rootView: select(opening: 0, inset: 50))
            host.frame = CGRect(x: 0, y: 0, width: 600, height: 500)
            await layout(host)
            host.rootView = select(opening: 1, inset: 50)
            await layout(host)
            let menu = try #require(actions.menu)
            #expect(menu.anchor.minX == 50)
            #expect(menu.anchor.width > 0)
            host.rootView = select(opening: 1, inset: 90)
            await layout(host)
            #expect(actions.menu?.anchor.minX == 90)
            #expect(actions.menu?.id == menu.id, "moving the trigger must not reopen the menu")

            let content = NSHostingView(rootView: menu.content)
            content.frame = CGRect(x: 0, y: 0, width: 300, height: 500)
            await layout(content)
            #expect((searchField(content) != nil) == (search == .always))
        }

        @Test func onlyTheTopMenuTakesTabAndCommandWClosesIt() async throws {
            let actions = ActionHandler(
                store: Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    unsent: .memory))
            let menu = WindowMenu(
                anchor: CGRect(x: 10, y: 300, width: 80, height: 28),
                pages: [("Main", []), ("Reviewer", [])], search: .always, close: {})
            actions.menu = menu
            let host = NSHostingView(
                rootView: Color.clear.frame(width: 500, height: 360)
                    .windowMenu(menu) { actions.menu = nil }
                    .environment(actions))
            await layout(host)
            let tabs = try #require(actions.activeMenuTabs)
            tabs.query = "gpt"
            #expect(tabs.press(KeyChord(.tab)))
            await layout(host)
            #expect(searchField(host)?.stringValue == "gpt")
            let over = UUID()
            actions.modals.push(over) {}
            #expect(actions.activeMenuTabs == nil)
            actions.modals.remove(over)
            #expect(actions.activeMenuTabs === tabs)
            #expect(ModalStack.closes(KeyChord(.w, [.command])) && actions.modals.closeTop())
            #expect(actions.menu == nil)
        }

        @Test func tabKeysKeepOneSearchAndLeaveItsCaretAlone() {
            let tabs = PitonMenuList.Tabs(["Main", "Reviewer", "Profiles"])
            #expect(tabs.press(KeyChord(.left)) && tabs.selection == 2)
            #expect(tabs.press(KeyChord(.right)) && tabs.selection == 0)
            tabs.query = "gpt"
            #expect(!tabs.press(KeyChord(.right)) && !tabs.press(KeyChord(.left)))
            #expect(!tabs.press(KeyChord(.tab, [.control])))
            #expect(tabs.press(KeyChord(.tab)) && tabs.selection == 1)
            #expect(tabs.query == "gpt")
            tabs.query = "gpt-6"
            #expect(tabs.press(KeyChord(.tab, [.shift])) && tabs.selection == 0)
            #expect(tabs.query == "gpt-6")
            #expect(tabs.press(KeyChord(.tab, [.shift])) && tabs.selection == 2)
            #expect(tabs.press(KeyChord(.tab)) && tabs.selection == 0)
            tabs.selection = 1
            #expect(tabs.query == "gpt-6", "touch shares the keyboard's query")
        }

        @Test func longMenuFitsAboveMovingTrigger() async throws {
            let entries = (1...30).map { MenuEntry(id: String($0), title: "Model \($0)", run: {}) }
            var bounds = CGRect.zero
            let list = PitonMenuList(
                entries: entries, tabs: .init(["Main", "Reviewer"]),
                search: .always, height: .select, close: {}
            )
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                bounds = $0
            }
            var menu = WindowMenu(anchor: CGRect(x: 50, y: 290, width: 70, height: 30), content: AnyView(list))
            func window(_ menu: WindowMenu) -> some View {
                Color.clear.frame(width: 500, height: 360).windowMenu(menu, close: {})
            }

            let host = NSHostingView(rootView: window(menu))
            host.frame = CGRect(x: 0, y: 0, width: 500, height: 360)
            await layout(host)
            #expect(bounds.height > 0 && bounds.minY >= 0 && bounds.maxY < menu.anchor.minY)
            // With the keyboard up in landscape there can be less than two rows left below the tabs.
            for y: CGFloat in [210, 150] {
                let original = bounds
                menu.anchor.origin.y = y
                host.rootView = window(menu)
                await layout(host)
                #expect(bounds.height > 0 && bounds.height < original.height)
                #expect(bounds.minY >= 0 && bounds.maxY < menu.anchor.minY)
                #expect(searchField(host) != nil)
            }
        }

        private func searchField(_ view: NSView) -> NSTextField? {
            if let field = view as? NSTextField, field.isEditable { return field }
            for child in view.subviews {
                if let field = searchField(child) { return field }
            }
            return nil
        }
    }
#endif
