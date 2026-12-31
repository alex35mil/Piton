#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// The session list as it changes, in a window never shown.
    @MainActor
    @Suite(.serialized)
    struct SessionListTests {
        private struct Sidebar: View {
            let actions: ActionHandler

            var body: some View {
                SessionListView(
                    store: actions.store,
                    selected: Binding(get: { actions.selected }, set: { actions.selected = $0 }))
            }
        }

        /// What the list shows: the store's lists, and the selection.
        private struct Shown {
            var sessions: [SessionEntry]
            var groups: [SessionGroup] = []
            var chats: [ChatEntry] = []
            var selected: SessionScreen?

            @MainActor func show(in actions: ActionHandler) {
                actions.store.sessions = sessions
                actions.store.sessionGroups = groups
                actions.store.chats = chats
                actions.selected = selected
            }
        }

        /// A session's word is its work's stage where it would say Working or Idle; what needs the user, or is ending, says
        /// so, and a session on no workflow keeps its status.
        @Test func aSessionNamesItsStage() throws {
            func label(_ status: SessionStatus, _ stage: WorkStage?) throws -> String {
                var fields: [String: JSON] = [:]
                if let stage { fields["stage"] = .string(stage.rawValue) }
                return StatusLabels.builtIn.word(try liveSession(status, fields))
            }
            for status in [SessionStatus.working, .idle] {
                #expect(try label(status, .starting) == "Starting")
                #expect(try label(status, .planning) == "Planning")
                #expect(try label(status, .implementing) == "Implementing")
                #expect(try label(status, .ready) == "Ready")
                #expect(try label(status, .shipped) == "Shipped")
                #expect(try label(status, .canceled) == "Canceled")
            }
            #expect(try label(.needsInput, .planning) == "Needs input")
            #expect(try label(.stopping, .implementing) == "Stopping")
            #expect(try label(.idle, .blocked) == "Blocked")
            for (stage, word) in [("blocked", "Blocked"), ("ready", "Stopped")] {
                let stopped = try sessionEntry(["state": .string("stopped"), "stage": .string(stage)])
                #expect(StatusLabels.builtIn.word(stopped) == word)
            }
            #expect(try label(.working, nil) == "Working")
            #expect(try label(.idle, nil) == "Idle")
        }

        private func session(_ key: Int64, _ status: SessionStatus = .idle) throws -> SessionEntry {
            try liveSession(
                status, ["key": .integer(key), "title": .string("Session \(key)"), "created_at": .integer(key)])
        }

        private func group(
            _ number: Int, chat: ChatID?, createdAt: UInt64, _ children: [SessionGroup.Child]
        ) -> SessionGroup {
            SessionGroup(
                parent: .init(id: "github:me/app#\(number)", reference: "#\(number)", title: "Epic", kind: .epic),
                chat: chat, createdAt: createdAt, children: children)
        }

        private func chat(_ id: ChatID, _ number: Int) -> ChatEntry {
            let item = SessionItem(id: "github:me/app#\(number)", reference: "#\(number)", title: "Epic")
            return ChatEntry(
                chat: id, scope: .parent(source: "/p/app", item: item), name: "Epic \(number)", parentKind: .epic)
        }

        private func withList(
            _ actions: ActionHandler, _ body: (NSView) async throws -> Void
        ) async throws {
            let host = NSHostingView(
                rootView: Sidebar(actions: actions).environment(actions).environment(\.scrollAnimates, false)
                    .environment(\.theme, Theme(Theme.builtIn, appearance: .dark)))
            let window = NSWindow(
                contentRect: CGRect(x: 0, y: 0, width: 320, height: 700), styleMask: [.borderless], backing: .buffered,
                defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            defer { window.close() }
            await settle(host)
            try await body(host)
        }

        private func settle(_ host: NSView) async {
            for _ in 0..<12 {
                host.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        private func picture(_ host: NSView) throws -> NSBitmapImageRep {
            let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
            host.cacheDisplay(in: host.bounds, to: rep)
            return rep
        }

        /// Whether two pictures show the same. A redrawn corner's pixels may be a shade or two off, and a few of them more
        /// where a covered card's accent bar is behind them; a selected card's surface is about 11 from another's, and that
        /// bar alone hundreds of pixels.
        private func same(_ one: NSBitmapImageRep, _ other: NSBitmapImageRep) throws -> Bool {
            let count = one.bytesPerRow * one.pixelsHigh
            guard count == other.bytesPerRow * other.pixelsHigh else { return false }
            let a = UnsafeBufferPointer(start: try #require(one.bitmapData), count: count)
            let b = UnsafeBufferPointer(start: try #require(other.bitmapData), count: count)
            return zip(a, b).count { abs(Int($0) - Int($1)) > 4 } <= 40
        }

        /// Shows each of `steps` in one list: after each it's drawn as a list made anew draws it, so no row is left from
        /// before, and none is in another's place.
        private func drawsEachAsNew(_ steps: [Shown]) async throws {
            let actions = handler()
            try await withList(actions) { host in
                for (index, step) in steps.enumerated() {
                    step.show(in: actions)
                    await settle(host)
                    let fresh = handler()
                    step.show(in: fresh)
                    try await withList(fresh) { made in
                        let asNew = try same(picture(host), picture(made))
                        #expect(asNew, "step \(index)")
                    }
                }
            }
        }

        @Test func aSelectedSessionJoinsAGroupThenAnotherIsSelected() async throws {
            let sessions = [try session(9), try session(8), try session(7)]
            let joined = Shown(
                sessions: sessions, groups: [group(10, chat: 1, createdAt: 8, [.session(8)])], chats: [chat(1, 10)],
                selected: .session(8))
            var other = joined
            other.selected = .session(7)
            var working = other
            working.sessions[1] = try session(8, .needsInput)
            try await drawsEachAsNew([Shown(sessions: sessions, selected: .session(8)), joined, other, working])
        }

        @Test func aSessionChangesGroupsThenLeavesThem() async throws {
            let sessions = [try session(9), try session(8), try session(7)]
            let chats = [chat(1, 10), chat(2, 20)]
            func shown(_ first: [SessionGroup.Child], _ second: [SessionGroup.Child], _ selected: SessionKey) -> Shown {
                Shown(
                    sessions: sessions,
                    groups: [group(10, chat: 1, createdAt: 8, first), group(20, chat: 2, createdAt: 6, second)],
                    chats: chats, selected: .session(selected))
            }
            try await drawsEachAsNew([
                shown([.session(8)], [.session(7)], 8),
                shown([], [.session(8), .session(7)], 8),
                shown([], [.session(8), .session(7)], 9),
                shown([], [.session(7)], 8),
                shown([], [.session(7)], 9),
            ])
        }

        /// A parent's chat heads its group, which may come under another's: its header becomes its chat's row, then
        /// moves with it.
        @Test func aSelectedChatsGroupJoinsAnother() async throws {
            let sessions = [try session(9), try session(8), try session(7)]
            let task = group(20, chat: 2, createdAt: 7, [.session(7)])
            let epic = group(10, chat: 1, createdAt: 8, [.session(8), .group(task)])
            let chats = [chat(1, 10), chat(2, 20)]
            func shown(_ groups: [SessionGroup], _ chats: [ChatEntry], _ selected: SessionScreen) -> Shown {
                Shown(sessions: sessions, groups: groups, chats: chats, selected: selected)
            }
            try await drawsEachAsNew([
                shown([group(20, chat: nil, createdAt: 7, [.session(7)])], [], .session(7)),
                shown([task], [chat(2, 20)], .chat(2)),
                shown([epic], chats, .chat(2)),
                shown([epic], chats, .session(9)),
                shown([task], [chat(2, 20)], .session(9)),
            ])
        }

        /// A session ships and is covered, is selected there, then works again.
        @Test func aSessionIsCoveredThenWholeAgain() async throws {
            func shown(_ stage: WorkStage, _ selected: SessionKey) throws -> Shown {
                let shipping = try liveSession(
                    .idle,
                    ["key": .integer(8), "created_at": .integer(8), "stage": .string(stage.rawValue)])
                return Shown(
                    sessions: [try session(9), shipping, try session(7)],
                    groups: [group(10, chat: 1, createdAt: 8, [.session(8), .session(7)])], chats: [chat(1, 10)],
                    selected: .session(selected))
            }
            try await drawsEachAsNew([
                shown(.ready, 7), shown(.shipped, 7), shown(.shipped, 8), shown(.shipped, 9), shown(.implementing, 9),
            ])
        }

        /// Selecting a session scrolls to it, in a group or in none.
        @Test func theListScrollsToTheSelectedSession() async throws {
            let actions = handler()
            let shown = Shown(
                sessions: try (1...60).reversed().map { try session($0) },
                groups: [group(10, chat: 1, createdAt: 0, [.session(2), .session(1)])], chats: [chat(1, 10)])
            shown.show(in: actions)
            try await withList(actions) { host in
                @MainActor func offset() -> CGFloat { actions.sidebar.glideOffset }
                #expect(offset() == 0)
                actions.selected = .session(30)
                await settle(host)
                let middle = offset()
                #expect(middle > 1500 && middle < 2700, "\(middle)")
                actions.selected = .session(1)
                await settle(host)
                let last = offset()
                #expect(last > 4400, "in the group at the end: \(last)")
                actions.selected = .session(60)
                await settle(host)
                #expect(offset() < 100, "\(offset())")
            }
        }
    }
#endif
