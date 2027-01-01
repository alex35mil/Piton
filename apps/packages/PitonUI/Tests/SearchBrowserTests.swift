import Foundation
import PitonBenchFixture
import SwiftUI
import Testing

@testable import PitonKit
@testable import PitonUI

/// A host with two sessions that have the words: 7, with two messages, and 8, with one.
private actor SearchHost: Transport {
    nonisolated let lines: AsyncThrowingStream<Data, Error>
    private let continuation: AsyncThrowingStream<Data, Error>.Continuation
    private(set) var requests: [JSON] = []

    init() { (lines, continuation) = AsyncThrowingStream<Data, Error>.makeStream() }

    func send(_ line: Data) async throws {
        let request = try JSONDecoder().decode(JSON.self, from: line)
        guard let type = request["type"]?.string, let id = request["id"] else { return }
        requests.append(request)
        var data: [String: JSON] = [:]
        switch type {
        case "sessions.subscribe":
            try push([
                "type": .string("sessions"), "sessions": .array([]), "drafts": .array([]),
                "draft_revision": .integer(0), "groups": .array([]),
            ])
        case "sessions.search":
            data = [
                "results": .array(
                    request["query"] == .string("nothing")
                        ? [] : [Self.result(7, 4), Self.result(8, 4), Self.result(7, 2)]),
                "words": .array([.string("sign")]), "more": .bool(false), "reading": .bool(false),
            ]
        case "session.watch":
            try push([
                "type": .string("snapshot"), "session": request["session"]!, "view": .integer(1), "seq": .integer(0),
                "first_id": .integer(2), "has_more": .bool(false), "state": .null,
                "items": .array(
                    [2, 4].map { id in
                        .object([
                            "type": .string("user"), "id": .integer(id), "timestamp": .integer(id),
                            "content": .string("sign and sign"),
                        ])
                    }),
            ])
        case "conversation.locate": data = ["item": request["at"]!]
        case "conversation.find":
            data = [
                "matches": .array([2, 4].map { .object(["item": .integer($0), "count": .integer(2)]) })
            ]
        default: break
        }
        try push(["type": .string("reply"), "id": id, "ok": .bool(true), "data": .object(data)])
    }

    /// Archived ones: the session list needs none of them.
    private static func result(_ session: Int64, _ at: Int64) -> JSON {
        .object([
            "session": .integer(session), "place": .object(["kind": .string("archived")]),
            "title": .string("Session \(session)"), "project": ProjectRef.at("/p/app").json, "role": .string("user"),
            "at": .integer(at), "text": .string("sign and sign"),
        ])
    }

    /// Lists session 7 in `state`.
    func list(_ state: String) throws {
        try push([
            "type": .string("sessions"), "drafts": .array([]), "draft_revision": .integer(0), "groups": .array([]),
            "sessions": .array([
                .object([
                    "key": .integer(7), "kind": .string("session"), "project": ProjectRef.at("/p/app").json,
                    "runtime": .string("sandbox"), "reviewers": .array([.object(["kind": .string("follow")])]),
                    "gates": .object(["plan": .bool(false), "submit": .bool(true), "ship": .bool(true)]),
                    "created_at": .integer(7), "updated_at": .integer(7), "workspace": .string("/p/app"),
                    "checkout": .object(["kind": .string("source")]), "state": .string(state),
                    "status": .string("idle"), "active_at": .integer(7), "clients": .integer(0),
                ])
            ]),
        ])
    }

    private func push(_ line: [String: JSON]) throws {
        continuation.yield(try JSONEncoder().encode(JSON.object(line)))
    }

    func close() async { continuation.finish() }
    func probe(within timeout: Duration, reason: String) async -> Bool { true }
    func traffic() async -> Traffic { Traffic() }
}

/// The search view's model over a host, without its view: the window's part of watching what's read is done here.
@MainActor
struct SearchBrowserTests {
    private let host = SearchHost()
    private let actions: ActionHandler
    private var search: SearchBrowserModel { actions.searchBrowser }
    private let modal: () -> Void

    init() {
        let host = host
        let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "test", device: .mac,
            connector: Connector(liveness: Liveness()) { _ in host }, unsent: .memory)
        let actions = ActionHandler(store: store)
        self.actions = actions
        modal = { actions.modals.push(actions.searchBrowser.modal) { actions.closeSearch() } }
    }

    /// Watches what the view reads, as the window does, until `holds`.
    private func until(_ holds: () -> Bool, _ line: SourceLocation = #_sourceLocation) async throws {
        for _ in 0..<500 {
            if let watched = actions.searchWatched, !watching.contains(watched.session) {
                watching.insert(watched.session)
                actions.store.watch(watched.session, as: watched.kind)
            }
            if holds() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        Issue.record("never held", sourceLocation: line)
    }

    private final class Watching { var sessions: Set<SessionKey> = [] }
    private let kept = Watching()
    private var watching: Set<SessionKey> {
        get { kept.sessions }
        nonmutating set { kept.sessions = newValue }
    }

    private func open() async throws {
        actions.store.start()
        try await until { actions.store.link == .connected }
        actions.perform(.searchSessions, on: [.app])
        modal()
        #expect(actions.searchingSessions && actions.activeOverlayKeys === search)
        search.text = "sign"
        try await until { search.reading?.finder.find.matches != nil }
    }

    /// The newest result is read at once; the arrows go through the sessions' results, and ⌘G through the matches in the
    /// one being read.
    @Test func resultsAreReadBesideTheList() async throws {
        try await open()
        defer { actions.store.stop() }
        #expect(search.groups.map(\.session) == [7, 8])
        #expect(search.selected?.message.at == 4 && search.selected?.session == 7)
        let finder = try #require(search.reading?.finder)
        #expect(finder.find.summary == "3 of 4", "its message's first")
        #expect(search.press(KeyChord(.g, [.command])) && finder.find.summary == "4 of 4")
        #expect(search.press(KeyChord(.g, [.shift, .command])) && finder.find.summary == "3 of 4")

        #expect(search.press(KeyChord(.down)))
        #expect(search.selected?.session == 7 && search.selected?.message.at == 2)
        try await until { finder.find.summary == "1 of 4" }
        #expect(search.reading?.finder === finder, "the same conversation goes to another message")
        _ = search.press(KeyChord(.down))
        _ = search.press(KeyChord(.down))
        try await until { search.reading?.result.session == 8 && search.reading?.finder.find.matches != nil }
        #expect(!finder.isActive)
        #expect(search.press(KeyChord(.up, [.option, .command])) && actions.conversationRequest?.session == 8)
        #expect(!search.press(KeyChord(.n, [.command])), "the window's: not while it's open")
        #expect(actions.path == [.app, .search, .conversation])
    }

    /// ⌘G into another message selects its result; a result the user selects meanwhile wins.
    @Test func theSelectionFollowsTheMatches() async throws {
        try await open()
        defer { actions.store.stop() }
        let finder = try #require(search.reading?.finder)
        _ = search.press(KeyChord(.g, [.shift, .command]))
        #expect(finder.find.summary == "2 of 4")
        try await until { search.selected?.message.at == 2 }
        #expect(search.reading?.result.message.at == 2 && finder.find.summary == "2 of 4", "only the selection moved")
        _ = search.press(KeyChord(.g, [.command]))
        search.select(search.results[2])
        try await until { search.reading?.result.session == 8 }
        #expect(search.selected?.session == 8)
    }

    #if os(macOS)
        /// Scrolls the results by the keymap's key, in a window too short for them (`FieldTypingTests.SearchScrolling`).
        fileprivate func scrollResults() async throws {
            let view = NSHostingView(
                rootView: SearchBrowser(model: search, store: actions.store, close: actions.closeSearch)
                    .environment(actions))
            let window = NSWindow(
                contentRect: CGRect(x: -20_000, y: -20_000, width: 900, height: 200), styleMask: [.borderless],
                backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            actions.store.start()
            defer {
                window.orderOut(nil)
                actions.store.stop()
            }
            try await until { actions.store.link == .connected }
            actions.perform(.searchSessions, on: [.app])
            window.contentView = view
            window.orderBack(nil)
            search.text = "sign"
            try await until { search.reading?.finder.find.matches != nil }
            let down = KeyChord(.down, [.control, .option, .command])
            try await until {
                view.layoutSubtreeIfNeeded()
                return search.list.glideRange.upperBound > 0
            }
            #expect(actions.activeOverlayKeys?.press(down) == true)
            // Off screen there's no display to draw its frames for.
            for _ in 0..<60 { search.list.glider.frame(elapsed: 1 / 60) }
            #expect(search.list.glideOffset > 0)
        }
    #endif

    /// The window and the search view show one session as it stops: each watches it anew, and one leaving it doesn't take it
    /// from the other.
    @Test func aSessionThatStopsStaysOnBothScreens() async throws {
        let store = actions.store
        store.start()
        defer { store.stop() }
        try await until { store.link == .connected }
        try await host.list("live")
        try await until { store.entry(7)?.live != nil }
        let live = WatchedConversation(session: 7, kind: .live)
        actions.watch([live, nil, live], after: [nil, nil, nil])
        try await until { store.models[7]?.items.count == 2 }
        try await host.list("stopped")
        try await until { store.entry(7)?.live == nil }
        #expect(store.models[7] == nil, "its view went with its pi")
        let stopped = WatchedConversation(session: 7, kind: .stopped)
        actions.watch([stopped, nil, stopped], after: [live, nil, live])
        try await until { store.models[7]?.items.count == 2 }
        actions.watch([stopped, nil, nil], after: [stopped, nil, stopped])
        #expect(store.models[7] != nil, "still in the window")
        actions.watch([nil, nil, nil], after: [stopped, nil, nil])
        #expect(store.models[7] == nil)
    }

    /// Opened from the search view, a conversation moves to the window with what's loaded, whichever comes first: the message
    /// being looked for, or the screens' change.
    @Test func anOpenedResultKeepsItsConversation() async throws {
        try await open()
        defer { actions.store.stop() }
        let result = try #require(search.reading?.result)
        let before = actions.watchedConversations
        search.open(result)
        let after = actions.watchedConversations
        #expect(before[0] == nil && before[2] != nil && after == [before[2], nil, nil])
        for _ in 0..<20 { await Task.yield() }
        actions.watch(after, after: before)
        #expect(actions.store.models[7] != nil)
        try await until { actions.finder(7).find.matches != nil }
        #expect(actions.finder(7).find.summary == "3 of 4" && actions.dialog == nil)
        let requests = await host.requests.compactMap { $0["type"]?.string }
        #expect(requests.filter { $0 == "session.watch" }.count == 1 && !requests.contains("session.unwatch"))
    }

    #if os(macOS)
        /// What's quoted from the conversation being read goes to the box the user is back at: the floating panel's while it's open
        /// under the search, else the window's.
        @Test func aQuoteGoesToTheBoxUnderIt() async throws {
            try await open()
            defer { actions.store.stop() }
            let quote = try #require(Quote([.text("said")]))
            #expect(!actions.canQuote, "no box under it")
            let window = LinkedBox()
            actions.register(box: window.link)
            actions.quote(quote)
            #expect(window.text.string == "> said\n\n" && !actions.searchingSessions)

            actions.modals.remove(search.modal)
            let modal = UUID()
            let panel = LinkedBox(in: modal)
            actions.float(.session(8))
            actions.floatingModal = modal
            actions.modals.push(modal) {}
            actions.register(box: panel.link)
            actions.perform(.searchSessions, on: [.app])
            self.modal()
            actions.quote(quote)
            #expect(panel.text.string == "> said\n\n" && window.text.string == "> said\n\n")
            #expect(!actions.searchingSessions && actions.floating == .session(8))
        }
    #endif

    /// Closed and opened again, it's as it was; ↩ shows the result in the window.
    @Test func itComesBackAsItWasLeft() async throws {
        try await open()
        defer { actions.store.stop() }
        _ = search.press(KeyChord(.down))
        try await until { search.reading?.result.message.at == 2 }
        // As its view does as it goes.
        actions.modals.closeTop()
        actions.modals.remove(search.modal)
        search.disappear()
        #expect(!actions.searchingSessions && actions.searchWatched == nil && search.reading == nil)
        actions.perform(.searchSessions, on: [.app])
        modal()
        search.appear()
        #expect(search.text == "sign" && search.selected?.message.at == 2)
        try await until { search.reading?.finder.find.summary == "1 of 4" }
        #expect(search.press(KeyChord(.return)))
        #expect(!actions.searchingSessions)
        guard case .past(let past)? = actions.selected else {
            Issue.record("expected the result's conversation, got \(String(describing: actions.selected))")
            return
        }
        #expect(past.session == 7 && actions.finder(7).isActive)
    }

    /// Narrow, only a tap reads one, and going back leaves the list and its selection.
    @Test func aNarrowWindowReadsOneOnlyWhenItsTapped() async throws {
        actions.store.start()
        defer { actions.store.stop() }
        try await until { actions.store.link == .connected }
        search.layout = .stack
        actions.perform(.searchSessions, on: [.app])
        search.text = "sign"
        try await until { search.status == .ready }
        #expect(search.selected == nil && search.reading == nil)
        search.select(search.results[1])
        #expect(search.reading?.result == search.results[1])
        search.stopReading()
        #expect(search.selected == search.results[1] && search.results.count == 3)
        search.select(search.results[1])
        #expect(search.reading != nil, "tapped again")
    }

    /// A chip in a message being read: its session is under the search view, which goes once there's one to show.
    @Test func aReferencedSessionLeavesTheSearch() async throws {
        try await open()
        defer { actions.store.stop() }
        actions.show(nil, named: "Fix login")
        #expect(actions.searchingSessions && actions.dialog != nil, "it's gone")
        actions.show(FoundSession(session: 9, place: .session, title: nil, project: nil), named: "Fix login")
        #expect(!actions.searchingSessions && actions.selected == .session(9))
    }

    @Test func nothingFoundReadsNothing() async throws {
        try await open()
        defer { actions.store.stop() }
        search.text = "nothing"
        try await until { search.groups.isEmpty && search.status == .ready }
        #expect(search.selected == nil && search.reading == nil)
        search.text = " "
        #expect(search.status == .empty)
    }
}

#if os(macOS)
    extension FieldTypingTests {
        /// The search view's field takes the focus as it opens, so its window is one of these.
        @MainActor
        @Suite(.serialized)
        struct SearchScrolling {
            @Test func theResultsScrollByTheirKey() async throws { try await SearchBrowserTests().scrollResults() }
        }
    }
#endif
