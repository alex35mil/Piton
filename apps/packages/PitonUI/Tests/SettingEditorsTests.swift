#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// A host that takes every `settings.set`, as the daemon does: it keeps the requests, and answers with its state
    /// with the value changed.
    private actor SettingsHost: Transport {
        nonisolated let lines: AsyncThrowingStream<Data, Error>
        private let continuation: AsyncThrowingStream<Data, Error>.Continuation
        private var state: [String: JSON]
        private(set) var changes: [JSON] = []

        init(state: [String: JSON]) {
            (lines, continuation) = AsyncThrowingStream<Data, Error>.makeStream()
            self.state = state
        }

        func send(_ line: Data) async throws {
            guard case .object(let request) = try JSONDecoder().decode(JSON.self, from: line),
                let type = request["type"]?.string, let id = request["id"]
            else { return }
            var data: [String: JSON] = [:]
            if type == "settings.set" {
                changes.append(.object(request))
                if case .array(let settings)? = state["settings"] {
                    state["settings"] = .array(
                        settings.map { setting in
                            guard case .object(var fields) = setting, fields["key"] == request["key"] else {
                                return setting
                            }
                            fields["value"] = request["value"]
                            return .object(fields)
                        })
                }
                data["state"] = .object(state)
            }
            let reply: JSON = .object(["type": .string("reply"), "id": id, "ok": .bool(true), "data": .object(data)])
            continuation.yield(try JSONEncoder().encode(reply))
            if type == "sessions.subscribe" {
                let sessions: JSON = .object([
                    "type": .string("sessions"), "sessions": .array([]), "drafts": .array([]), "groups": .array([]),
                ])
                continuation.yield(try JSONEncoder().encode(sessions))
            }
        }

        func close() async { continuation.finish() }
        func probe(within timeout: Duration, reason: String) async -> Bool { true }
        func traffic() async -> Traffic { Traffic() }
    }

    extension FieldTypingTests {
        /// The generic rows and editors against a host: what each control sends. The settings are Workspace's, as the
        /// daemon lists them in the protocol fixture.
        @MainActor
        struct SettingEditorsTests {
            /// A setting's row, following the store as a settings page does.
            private struct Row: View {
                let store: Store
                let scope: SettingScope
                let key: String

                var body: some View {
                    NavigationStack {
                        PitonPage("Page") {
                            if let setting = store.daemon?.setting(scope, key) {
                                PitonSection { GenericSettingRow(store: store, setting: setting) }
                            }
                        }
                    }
                }
            }

            private func connected() async throws -> (Store, SettingsHost) {
                let fixture = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                    .appending(path: "../../PitonKit/Tests/Fixtures/daemon.json")
                let data = try Data(contentsOf: fixture)
                guard case .object(let line) = try JSONDecoder().decode(JSON.self, from: data),
                    case .object(let state)? = line["state"],
                    case .daemon(let daemon) = try JSONDecoder().decode(Incoming.self, from: data)
                else {
                    Issue.record("not a daemon line")
                    throw CancellationError()
                }
                let host = SettingsHost(state: state)
                let liveness = Connector.standard(.remote(url: URL(string: "ws://127.0.0.1:1")!)).liveness
                let store = Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    connector: Connector(liveness: liveness) { _ in host }, unsent: .memory)
                store.start()
                for _ in 0..<200 where store.link != .connected { try await Task.sleep(for: .milliseconds(10)) }
                try #require(store.link == .connected)
                store.daemon = daemon
                return (store, host)
            }

            private func show(_ store: Store, _ scope: SettingScope, _ key: String) async -> KeyWindow {
                await KeyWindow.showing(
                    Row(store: store, scope: scope, key: key).environment(ActionHandler(store: store)),
                    size: CGSize(width: 645, height: 600))
            }

            /// A client setting's change names the device section: the host refuses one without.
            @Test func aNumberOfAClientSettingGoesToADeviceSection() async throws {
                let (store, host) = try await connected()
                defer { store.stop() }
                let window = await show(store, .client, LayoutPreferences.columnMaxWidthKey)
                let field = try #require(window.fields.first)
                try await window.type("900", into: field)
                try await window.submit(field)
                let change = try #require(await host.changes.first)
                #expect(change["value"] == .integer(900) && change["section"] == .string("default"))
                #expect(change["local"] == nil)
            }

            @Test func aChoiceOfAClientSettingGoesToADeviceSection() async throws {
                let (store, host) = try await connected()
                defer { store.stop() }
                let cards = try #require(store.daemon?.setting(.client, LayoutPreferences.sessionCardsKey))
                guard case .choice(let options) = cards.valueType else {
                    Issue.record("a choice")
                    return
                }
                let select = GenericSettingRow(store: store, setting: cards).select(options)
                #expect(select.label == "Normal" && select.options.map(\.title) == ["Normal", "Compact"])
                select.options[1].choose()
                for _ in 0..<100 where await host.changes.isEmpty { try await Task.sleep(for: .milliseconds(10)) }
                let change = try #require(await host.changes.first)
                #expect(change["value"] == .string("compact") && change["section"] == .string("default"))
            }

            /// A host setting's change names no section and no file: it stays in the file that sets it.
            @Test func aNumberOfAHostSettingStaysInItsFile() async throws {
                let (store, host) = try await connected()
                defer { store.stop() }
                let window = await show(store, .host, "workspace.widgets.context.zones.warning")
                let field = try #require(window.fields.first)
                try await window.type("60", into: field)
                try await window.submit(field)
                let change = try #require(await host.changes.first)
                #expect(change["value"] == .integer(60) && change["section"] == nil && change["local"] == nil)
            }

            /// The phone's list has the handles too, beside rows that open their page.
            @Test func thePhonesListHasHandles() async throws {
                final class Orders { var saved: [[String]] = [] }
                let orders = Orders()
                let editor = PitonListEditor<EmptyView, EmptyView>(
                    title: "List",
                    rows: ["A", "B", "C"].map { EditorRow(id: $0, text: $0, remove: {}) }, add: .none, scoped: false,
                    reorder: {
                        orders.saved.append($0)
                        return false
                    })
                let window = await phone(ListEditorPage(editor: editor))
                #expect(try await window.perform("Move Down", on: "Reorder A"))
                // Refused: the list is as it was, so the same move makes the same order.
                #expect(try await window.perform("Move Down", on: "Reorder A"))
                #expect(orders.saved == [["B", "A", "C"], ["B", "A", "C"]])
            }

            @Observable final class Late {
                var rows = ["A", "B", "C"]
            }

            /// A save returns before the page has the changed list (a pushed page gets it a moment later): the moved row
            /// stays where it was put, never back in its old place meanwhile, and can be moved again after.
            @Test(arguments: [UserInterfaceSizeClass.compact, .regular])
            func aMovedRowStaysPutUntilTheListChanges(width: UserInterfaceSizeClass) async throws {
                struct Page: View {
                    let model: Late
                    let width: UserInterfaceSizeClass

                    var body: some View {
                        let editor = PitonListEditor<EmptyView, EmptyView>(
                            title: "List", rows: model.rows.map { EditorRow(id: $0, text: $0, remove: {}) },
                            add: .none, scoped: false,
                            reorder: { order in
                                Task {
                                    try? await Task.sleep(for: .milliseconds(100))
                                    model.rows = order
                                }
                                return true
                            })
                        switch width {
                        case .compact: ListEditorPage(editor: editor)
                        default: editor
                        }
                    }
                }
                let model = Late()
                let window = await phone(Page(model: model, width: width))
                let down = try await window.values(on: "Reorder A", after: "Move Down")
                #expect(down == ["2 of 3"] && model.rows == ["B", "A", "C"])
                let again = try await window.values(on: "Reorder A", after: "Move Down")
                #expect(again == ["3 of 3"] && model.rows == ["B", "C", "A"])
                // Changed from elsewhere, back to where it started: the rows follow.
                model.rows = ["A", "B", "C"]
                await window.settle()
                let after = try await window.values(on: "Reorder A", after: "Move Down")
                #expect(after == ["2 of 3"])
            }

            /// VoiceOver moves a widget with the handle's actions: the first has no Move Up, nor the last Move Down.
            @Test func voiceOverMovesAWidget() async throws {
                let (store, host) = try await connected()
                defer { store.stop() }
                // Limits, Work (extended), Diff.
                let window = await show(store, .client, SessionWidgetPreferences.key)
                #expect(try await !window.perform("Move Up", on: "Reorder Limits"), "first")
                #expect(try await window.perform("Move Down", on: "Reorder Limits"))
                let work: JSON = .object(["name": .string("work"), "extended": .bool(true)])
                let moved = try #require(await host.changes.first)
                #expect(moved["value"] == .array([work, .string("limits"), .string("diff")]))
                #expect(moved["section"] == .string("default"))
                #expect(try await window.perform("Move Up", on: "Reorder Limits"), "now second")
                #expect(await host.changes.last?["value"] == .array([.string("limits"), work, .string("diff")]))
                #expect(try await !window.perform("Move Down", on: "Reorder Diff"), "last")
                #expect(try await window.press("Remove Diff"))
                #expect(await host.changes.last?["value"] == .array([.string("limits"), work]))
                #expect(await host.changes.count == 3)
            }

            /// A list whose order means something is reordered, one item twice in it too: trading its two copies changes
            /// nothing, so nothing is sent and the rows can be moved again.
            @Test func argumentsAreReordered() async throws {
                let (store, host) = try await connected()
                defer { store.stop() }
                // -v, x, -v.
                let window = await show(store, .host, "pi.args")
                #expect(try await window.perform("Move Down", on: "Reorder x"))
                #expect(await host.changes.map { $0["value"] } == [.array(["-v", "-v", "x"].map(JSON.string))])
                #expect(try await window.perform("Move Down", on: "Reorder -v"), "onto its other copy")
                #expect(await host.changes.count == 1)
                #expect(try await window.perform("Move Up", on: "Reorder x"))
                #expect(await host.changes.last?["value"] == .array(["-v", "x", "-v"].map(JSON.string)))
                #expect(await host.changes.count == 2)
            }

            /// Folders are shown by name: they have no order to change.
            @Test func foldersHaveNoHandles() async throws {
                let (store, host) = try await connected()
                defer { store.stop() }
                let window = await show(store, .host, "projects.folders")
                #expect(await !window.has("Reorder ~/Projects"))
                #expect(try await window.press("Remove ~/Projects"))
                #expect(await host.changes.map { $0["value"] } == [.null])
            }

            private struct Item: Identifiable { let id: String }

            /// Dragging a row makes the ones it passes step aside; dropped, the rows keep the new order while it's saved
            /// once, and follow the list again after.
            @Test func aDropSavesTheOrderOnce() async throws {
                final class Saves {
                    var orders: [[String]] = []
                    var answer: CheckedContinuation<Bool, Never>?
                }
                let saves = Saves()
                let save: ([String]) async -> Bool = { order in
                    saves.orders.append(order)
                    return await withCheckedContinuation { saves.answer = $0 }
                }
                let order = ["a", "b", "c"]
                let items = order.map(Item.init)
                let reorder = RowReorder()
                for id in order { reorder.measured(id, height: 40) }

                // Dropped in its place: nothing to save.
                reorder.drag("a", by: 10)
                reorder.drop(in: order, save: save)
                #expect(!reorder.isDragging && saves.orders.isEmpty)

                reorder.drag("a", by: 30)
                #expect(order.map { reorder.offset($0, in: order) } == [30, -40, 0])
                reorder.drag("a", by: 70)
                #expect(order.map { reorder.offset($0, in: order) } == [70, -40, -40])
                #expect(reorder.isLifted("a") && !reorder.isLifted("b"))
                reorder.drop(in: order, save: save)
                #expect(reorder.shown(items).map(\.id) == ["b", "c", "a"], "while it's saved")
                #expect(order.allSatisfy { reorder.offset($0, in: order) == 0 } && !reorder.isEnabled)
                for _ in 0..<100 where saves.answer == nil { try await Task.sleep(for: .milliseconds(5)) }
                #expect(saves.orders == [["b", "c", "a"]])
                // Refused: the list's own order again.
                saves.answer?.resume(returning: false)
                for _ in 0..<100 where !reorder.isEnabled { try await Task.sleep(for: .milliseconds(5)) }
                #expect(reorder.shown(items).map(\.id) == order && reorder.isEnabled)

                // Taken: the order stays until the list has it.
                saves.answer = nil
                reorder.drag("a", by: 70)
                reorder.drop(in: order, save: save)
                for _ in 0..<100 where saves.answer == nil { try await Task.sleep(for: .milliseconds(5)) }
                saves.answer?.resume(returning: true)
                try await Task.sleep(for: .milliseconds(50))
                #expect(reorder.shown(items).map(\.id) == ["b", "c", "a"])
                reorder.listChanged()
                #expect(reorder.shown(items).map(\.id) == order && reorder.isEnabled)

                // Upwards, and a drag the system takes away.
                reorder.drag("c", by: -30)
                #expect(order.map { reorder.offset($0, in: order) } == [0, 40, -30])
                reorder.cancel()
                #expect(!reorder.isDragging && saves.orders.count == 2)
            }

            /// Where a dragged row lands: past each row whose middle its leading edge crossed, whatever their heights.
            @Test func aRowLandsPastTheMiddlesItCrossed() {
                func target(_ from: Int, _ offset: CGFloat) -> Int {
                    RowReorder.target(from: from, offset: offset, heights: [40, 60, 80])
                }
                #expect(target(0, 30) == 0 && target(0, 31) == 1)
                #expect(target(0, 100) == 1 && target(0, 101) == 2 && target(0, 900) == 2)
                #expect(target(2, -30) == 2 && target(2, -31) == 1 && target(2, -81) == 0 && target(2, -900) == 0)
            }

            /// On the phone, a pair's page saves both texts together, and puts both back when they're refused.
            @Test func aPairsPageSavesBothTexts() async throws {
                final class Changes { var sent: [[String]] = [] }
                let changes = Changes()
                let row = EditorRow<EmptyView>(
                    id: "0", text: "Brewing",
                    name: .pair(
                        second: "Brewed",
                        change: { first, second in
                            changes.sent.append([first, second])
                            return false
                        }), remove: {})
                let window = await phone(EditorEntryPage(row: row))
                #expect(try await !window.press("Save"), "nothing to save")
                let fields = window.fields
                try #require(fields.count == 2)
                let first = try #require(fields.first { $0.stringValue == "Brewing" })
                let second = try #require(fields.first { $0.stringValue == "Brewed" })
                try await window.type("Roasting", into: first)
                try await window.type("Roasted", into: second)
                #expect(try await window.press("Save"))
                #expect(changes.sent == [["Roasting", "Roasted"]])
                await window.leaveField()
                #expect(first.stringValue == "Brewing" && second.stringValue == "Brewed")
            }

            private func phone(_ page: some View) async -> KeyWindow {
                let store = Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .iphone,
                    unsent: .memory)
                return await KeyWindow.showing(
                    NavigationStack { page }
                        .environment(\.horizontalSizeClass, .compact).environment(ActionHandler(store: store)),
                    size: CGSize(width: 390, height: 600))
            }
        }
    }
#endif
