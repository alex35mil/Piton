import Foundation
import Testing

@testable import PitonKit

/// A group's shipped sessions in the list. Each test writes its lines short: `7` a whole card, `(7)` a covered one, `[7 8]`
/// an expanded pile's row, `>` before a line whose card covers the one above, `*` a chat, `-` a bare header.
struct ShippedPileTests {
    private static let shipped: [String: JSON] = ["stage": .string("shipped")]

    /// Sessions by key: those in `shipped` idle with their work shipped, the others idle in Ready.
    private func sessions(
        _ keys: ClosedRange<Int64>, shipped: Set<Int64>, _ fields: [Int64: [String: JSON]] = [:]
    ) throws -> [SessionEntry] {
        try keys.map { key in
            let stage = shipped.contains(key) ? Self.shipped : ["stage": .string("ready")]
            return try ListedSessions.session(key, stage.merging(fields[key] ?? [:]) { $1 })
        }
    }

    private func content(
        _ sessions: [SessionEntry], _ children: [SessionGroup.Child], chats: [ChatEntry] = [],
        shipped: ShippedCards = .piled(expanded: []), filter: SessionFilter = SessionFilter()
    ) -> SessionListContent {
        SessionListContent(
            Store.group(
                sessions, groups: [ListedSessions.epic(children)], chats: [ListedSessions.epicChat()] + chats),
            unfolded: [], shipped: shipped, filter: filter)
    }

    /// The group's lines under its head.
    private func drawn(_ content: SessionListContent) -> [String] {
        content.projects.flatMap(\.rows).flatMap { row -> [String] in
            switch row {
            case .session: []
            case .group(_, let lines): lines.dropFirst().map(short)
            }
        }
    }

    private func short(_ line: GroupLine) -> String {
        let item =
            switch line.item {
            case .chat, .projectChat: "*"
            case .header: "-"
            case .session(let session): "\(session.key)"
            case .covered(let session, _): "(\(session.key))"
            case .pile(let pile): "[\(pile.sessions.map(String.init).joined(separator: " "))]"
            }
        return (line.covers == nil ? "" : ">") + item
    }

    @Test func eachRunIsCoveredByTheCardAfterItAndTheOrderStays() throws {
        let sessions = try sessions(1...8, shipped: [1, 2, 3, 5, 7, 8])
        let children = (1...8).map { SessionGroup.Child.session($0) }
        let list = content(sessions, children)
        #expect(drawn(list) == ["(1)", ">(2)", ">(3)", ">4", "(5)", ">6", "(7)", ">8"], "nothing covers the last one")
        #expect(list.order == [.chat(3)] + (1...8).map { .session($0) }, "the keys go through the covered ones too")
        #expect(list.id(of: .session(2)) == "session:2")
        #expect(list.pile(holding: 2)?.sessions == [1, 2, 3])
        #expect(list.pile(holding: 8)?.sessions == [7, 8], "the whole one is of its pile")
        #expect(list.pile(holding: 4) == nil)
        #expect(drawn(content(sessions, children, shipped: .whole)) == (1...8).map(String.init))
    }

    @Test func oneAloneAtTheEndIsNoPile() throws {
        #expect(try drawn(content(sessions(1...2, shipped: [2]), [.session(1), .session(2)])) == ["1", "2"])
        #expect(try drawn(content(sessions(1...1, shipped: [1]), [.session(1)])) == ["1"])
    }

    /// Any of its sessions keeps a pile expanded, so one that ships into it doesn't collapse it.
    @Test func anExpandedPileHasARowOverIt() throws {
        let children = (1...5).map { SessionGroup.Child.session($0) }
        let before = try content(sessions(1...5, shipped: [1, 2, 4]), children, shipped: .piled(expanded: [1, 2]))
        #expect(drawn(before) == ["[1 2]", "1", "2", "3", "(4)", ">5"])
        #expect(before.pile(holding: 2)?.sessions == [1, 2])
        #expect(before.order == [.chat(3)] + (1...5).map { .session($0) })
        let after = try content(sessions(1...5, shipped: [1, 2, 3, 4]), children, shipped: .piled(expanded: [1, 2]))
        #expect(drawn(after) == ["[1 2 3 4]", "1", "2", "3", "4", "5"])
        guard case .group(_, let lines)? = after.projects[0].rows.first else {
            Issue.record("expected the Epic's group")
            return
        }
        #expect(lines.map(\.rails) == [[]] + Array(repeating: [.through], count: 5) + [[.turn]])
    }

    /// A nested group's chat covers the card before it; a header has no surface to. A nested group has piles of its own.
    @Test func aNestedGroupCoversOnlyWithItsChat() throws {
        let sessions = try sessions(1...4, shipped: [1, 2, 3])
        func children(chat: ChatID?) -> [SessionGroup.Child] {
            [
                .session(1), .session(2),
                .group(
                    SessionGroup(
                        parent: .init(id: "github:me/app#20", reference: "#20", title: "API", kind: .task), chat: chat,
                        createdAt: 1, children: [.session(3), .session(4)])),
            ]
        }
        let chat = ChatEntry(
            chat: 4,
            scope: .parent(
                source: "/p/app", item: SessionItem(id: "github:me/app#20", reference: "#20", title: "API")),
            name: "API", parentKind: .task)
        #expect(drawn(content(sessions, children(chat: 4), chats: [chat])) == ["(1)", ">(2)", ">*", "(3)", ">4"])
        #expect(drawn(content(sessions, children(chat: nil))) == ["(1)", ">2", "-", "(3)", ">4"])
    }

    /// Only a card that says Shipped, with no flag, is covered.
    @Test func whatNeedsTheUserOrRunsStaysWhole() throws {
        let children = (1...6).map { SessionGroup.Child.session($0) }
        let sessions = try sessions(
            1...6, shipped: [1, 2, 3, 4, 5],
            [
                2: ListedSessions.flag("on_hold"), 3: ListedSessions.live("needs_input"),
                4: ListedSessions.live("working"),
            ])
        #expect(drawn(content(sessions, children)) == ["(1)", ">2", "3", "4", "(5)", ">6"])
    }

    @Test func aFilterListsWholeCards() throws {
        let children = (1...3).map { SessionGroup.Child.session($0) }
        let list = try content(
            sessions(1...3, shipped: [1, 2]), children, filter: SessionFilter([.stage(.shipped)]))
        #expect(drawn(list) == ["1", "2"])
    }
}
