import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

/// `/p/app` with a chat over a thread, an Epic over two sessions, two sessions of its own, and a draft; `/p/site` with one
/// session.
private struct Listed {
    static let now = Date(timeIntervalSince1970: 1_700_000_000)
    static let today = UInt64(now.timeIntervalSince1970 * 1000)
    static let day: UInt64 = 86_400_000

    let groups: [ProjectGroup]

    init(_ change: [Int64: [String: JSON]] = [:]) throws {
        let at = { (days: UInt64) in ["message_at": JSON.integer(Int64(Self.today - days * Self.day))] }
        let make = { (key: Int64, fields: [[String: JSON]]) in
            try ListedSessions.session(
                key, (fields + [change[key] ?? [:]]).reduce(into: [:]) { $0.merge($1) { $1 } })
        }
        groups = Store.group(
            [
                try ListedSessions.thread(20, at(0)),
                try make(30, [ListedSessions.live("needs_input"), ["stage": .string("planning")], at(0)]),
                try make(31, [ListedSessions.stopped, ["stage": .string("shipped")], at(9)]),
                try make(
                    60,
                    [
                        ListedSessions.live("working"), ["stage": .string("implementing"), "unread": .bool(true)],
                        at(0),
                    ]),
                try make(
                    61,
                    [
                        ["stage": .string("ready"), "title": .string("Résumé import")],
                        [
                            "flag": .object([
                                "key": .string("on_hold"), "note": .string("after the release"),
                                "kind": .object([
                                    "name": .string("On Hold"), "color": .string("gray"),
                                    "priority": .string("low"),
                                ]),
                            ])
                        ], at(3),
                    ]),
                try make(70, [["project": ProjectRef.at("/p/site").json], ListedSessions.stopped, at(0)]),
            ],
            drafts: [try ListedSessions.draft("d", "Try it", at: Self.today)],
            groups: [ListedSessions.epic([.session(30), .session(31)])],
            chats: [ListedSessions.projectChat, ListedSessions.epicChat()])
    }

    func content(_ criteria: [SessionCriterion], text: String = "", keeping: SessionListRow? = nil)
        -> SessionListContent
    {
        SessionListContent(
            groups, unfolded: [], shipped: .whole, filter: SessionFilter(criteria, text: text), keeping: keeping,
            now: Self.now)
    }

    func choices(_ filter: SessionFilter = SessionFilter(), current: ProjectID? = nil) -> SessionFilterChoices {
        SessionFilterChoices(
            groups, filter: filter, labels: .builtIn,
            flags: [SessionFlagKind(key: "on_hold", name: "On Hold", color: .gray)], current: current, now: Self.now)
    }
}

/// Values of one filter widen the list, different filters narrow it, and a row that can't have a filter's value is hidden.
@Test func aFilterLeavesTheRowsItMatches() throws {
    let listed = try Listed()
    #expect(listed.content([.agent(.needsInput)]).order == [.session(30)])
    #expect(listed.content([.agent(.needsInput), .agent(.working)]).order == [.session(60), .session(30)])
    #expect(listed.content([.agent(.stopped), .project(.init(.at("/p/site")))]).order == [.session(70)])
    #expect(listed.content([.stage(.shipped)]).order == [.session(31)], "without the fold of stopped sessions")
    #expect(listed.content([.flag(.any)]).order == [.session(61)])
    #expect(listed.content([.flag(.kind("on_hold"))]).order == [.session(61)])
    #expect(listed.content([.unread(.unread)]).order == [.session(60)])
    #expect(listed.content([.draft(.present)]).order == [.draft("d")])
    #expect(!listed.content([.unread(.read)]).order.contains(.draft("d")), "a draft is neither")
    #expect(!listed.content([.flag(.none)]).order.contains(.chat(3)), "a chat that never ran has no flag to lack")
    #expect(listed.content([.lastActivity(.thisWeek)]).order == [.session(61)])
    #expect(listed.content([.lastActivity(.older)]).order == [.session(31)])
    #expect(listed.content([.stage(.ready), .agent(.working)]).order.isEmpty)
    #expect(listed.content([.project(.init(.at("/p/site")))]).projects.map(\.id) == [ProjectRef.at("/p/site").id])
}

/// What an agent is doing, for every state a session can be in.
@Test func everyStateIsOneActivity() throws {
    let step: [String: JSON] = ["run": .string("first"), "step": .string("launch")]
    let states: [(SessionCriterion.AgentActivity, [String: JSON])] = [
        (.needsInput, ListedSessions.live("needs_input")), (.working, ListedSessions.live("working")),
        (.idle, ListedSessions.live("idle")), (.stopped, ListedSessions.live("stopping")),
        (.stopped, ListedSessions.stopped), (.stopped, ["state": .string("deleting")]),
        (.working, ["state": .string("creating")].merging(step) { $1 }),
        (.failed, ["state": .string("delete_failed"), "message": .string("busy")]),
        (.failed, ["state": .string("clear_failed"), "message": .string("busy")]),
        (
            .failed,
            [
                "state": .string("failed"), "error": .object(["kind": .string("launch")]),
                "message": .string("no pi"),
            ].merging(step) { $1 }
        ),
    ]
    for (activity, state) in states {
        let listed = try Listed([60: state])
        for other in SessionCriterion.AgentActivity.allCases {
            #expect(listed.content([.agent(other)]).order.contains(.session(60)) == (other == activity))
        }
    }
}

/// Text is looked for word by word, whatever its case and accents, in a row's own texts and its parents' names.
@Test func textIsLookedForInARowsTexts() throws {
    let listed = try Listed()
    let found = { (text: String) in listed.content([], text: text).order }
    #expect(found("resume IMPORT") == [.session(61)])
    #expect(found("on hold") == [.session(61)] && found("release") == [.session(61)], "its flag and note")
    #expect(found("rollout") == [.chat(3), .session(30), .session(31)], "an Epic's name finds what's under it")
    #expect(found("#10 30") == [.session(30)])
    #expect(found("w60") == [.session(60)], "its worker")
    #expect(found("site") == [.session(70)])
    #expect(found("try") == [.draft("d")])
    #expect(found("zebra").isEmpty)
    #expect(listed.content([], text: "  ").filtered == nil, "spaces look for nothing")
}

/// A parent that doesn't match stays over a child that does, and the keys pass it by; the counts leave it out.
@Test func aParentStaysOverWhatMatches() throws {
    let content = try Listed().content([.agent(.needsInput)])
    let project = try #require(content.projects.first)
    #expect(content.projects.count == 1)
    #expect(project.order == [.chat(3), .session(30)])
    #expect(content.isContext(.chat(3)) && !content.isContext(.session(30)))
    #expect(project.chatLines.isEmpty, "the project's chat with nothing left under it")
    #expect(content.id(of: .chat(3)) != nil)
    #expect(project.filtered == .init(shown: 1, total: 8))
    #expect(content.filtered == .init(count: .init(shown: 1, total: 9), hiddenUnread: 1, hiddenNeedingInput: 0))
    #expect(project.fold == nil)
    // Its thread left: the project's chat heads it, as an Epic's does.
    let thread = try Listed().content([.agent(.idle), .lastActivity(.today)])
    #expect(thread.projects[0].chatLines.compactMap(\.row) == [.chat(2), .session(20)])
    #expect(thread.order == [.session(20)])
}

/// The open row stays once it stops matching, in its place, and isn't counted as a match; one that was never there isn't
/// brought in when nothing asks to keep it.
@Test func theOpenRowIsKept() throws {
    let answered = try Listed([30: ListedSessions.live("working")])
    let filter: [SessionCriterion] = [.agent(.needsInput)]
    #expect(answered.content(filter).order.isEmpty)
    let kept = answered.content(filter, keeping: .session(30))
    #expect(kept.order == [.session(30)] && kept.kept == .session(30) && !kept.matches(.session(30)))
    #expect(try Listed().content(filter, keeping: .session(30)).kept == nil, "it matches")
    #expect(answered.content(filter, keeping: .session(999)).order.isEmpty, "gone")
}

/// Beside each value is how many rows it would leave with the other filters and the text as they are, whatever is chosen
/// in its own.
@Test func valuesCountWhatTheyWouldLeave() throws {
    let listed = try Listed()
    let all = listed.choices()
    #expect(all.count(.agent(.needsInput)) == 1 && all.count(.agent(.stopped)) == 2)
    #expect(all.count(.project(.init(.at("/p/app")))) == 8 && all.count(.project(.init(.at("/p/site")))) == 1)
    let site = listed.choices(SessionFilter([.project(.init(.at("/p/site")))]))
    #expect(site.count(.project(.init(.at("/p/app")))) == 8, "choosing it too would add them")
    #expect(site.count(.agent(.needsInput)) == 0 && site.count(.agent(.stopped)) == 1)
    #expect(listed.choices(SessionFilter(text: "resume")).count(.stage(.ready)) == 1)
    let both = SessionFilter([.project(.init(.at("/p/site"))), .agent(.working)])
    #expect(listed.choices(both).count(.stage(.implementing)) == 0, "two filters miss it")
    // Every count is what choosing it alone in its filter leaves.
    for kind in SessionCriterion.Kind.allCases {
        for choice in all.choices(kind) {
            let left = listed.content([choice.criterion]).filtered?.count.shown
            #expect(left == choice.count, "\(choice.name)")
        }
    }
}

/// The projects start with the chosen ones, then the open session's, those with a match, and the rest by name. What's
/// chosen stays offered when nothing has it any more.
@Test func valuesAreNamedAndOrdered() throws {
    let listed = try Listed()
    let names = { (filter: SessionFilter, current: ProjectID?, kind: SessionCriterion.Kind) in
        listed.choices(filter, current: current).choices(kind).map(\.name)
    }
    #expect(names(SessionFilter(), nil, .project) == ["app", "site"])
    #expect(names(SessionFilter(), ProjectRef.at("/p/site").id, .project) == ["site", "app"])
    #expect(names(SessionFilter([.agent(.needsInput)]), nil, .project) == ["app", "site"])
    #expect(
        names(SessionFilter([.project(.init(.at("/p/gone")))]), ProjectRef.at("/p/site").id, .project) == [
            "gone", "site", "app",
        ])
    #expect(
        names(SessionFilter(), nil, .stage)
            == ["Planning", "Implementing", "Blocked", "Ready", "Shipped", "Canceled"])
    #expect(names(SessionFilter(), nil, .flag) == ["Any Flag", "On Hold", "No Flag"])
    #expect(
        names(SessionFilter([.flag(.kind("old"))]), nil, .flag) == ["Any Flag", "On Hold", "Removed Flag", "No Flag"])
    let labels = try JSONDecoder().decode(
        StatusLabels.self,
        from: Data(
            """
            {"starting":"a","planning":"b","implementing":"c","blocked":"d","ready":"Your turn","shipped":"f","canceled":"g",
             "working":"Busy","idle":"h","needs_input":"i","stopping":"j","stopped":"k"}
            """.utf8))
    let renamed = SessionFilterChoices(listed.groups, filter: SessionFilter(), labels: labels, flags: [], current: nil)
    #expect(renamed.name(.agent(.working)) == "Busy" && renamed.name(.stage(.ready)) == "Your turn")
}

/// Unread and Draft hold one value, and Any Flag takes the place of single flags, and they its.
@Test func someValuesTakeAnothersPlace() {
    var filter = SessionFilter()
    let toggle = { (criterion: SessionCriterion) in
        filter.toggle(criterion)
        return filter.criteria
    }
    #expect(toggle(.unread(.unread)) == [.unread(.unread)])
    #expect(toggle(.unread(.read)) == [.unread(.read)])
    #expect(toggle(.unread(.read)).isEmpty)
    #expect(toggle(.flag(.kind("a"))) == [.flag(.kind("a"))])
    #expect(toggle(.flag(.none)) == [.flag(.kind("a")), .flag(.none)])
    #expect(toggle(.flag(.any)) == [.flag(.any)])
    #expect(toggle(.flag(.kind("b"))) == [.flag(.kind("b"))])
    #expect(toggle(.project(.init(.at("/p/a")))) == [.flag(.kind("b")), .project(.init(.at("/p/a")))])
    #expect(toggle(.project(.init(.at("/p/b")))).count == 3 && filter.kinds == [.flag, .project])
}

/// The chosen values come back on the next launch, and the text doesn't; what can't be read is no filter.
@Test func theFilterIsRememberedWithoutItsText() throws {
    let defaults = try #require(UserDefaults(suiteName: "session-filter-\(UUID().uuidString)"))
    let preferences = SessionFilterPreferences(defaults: defaults)
    #expect(!preferences.filter.isOn)
    let chosen: [SessionCriterion] = [
        .project(.init(.at("/p/app"))), .agent(.needsInput), .stage(.blocked), .flag(.kind("on_hold")), .flag(.none),
        .unread(.read), .draft(.absent), .lastActivity(.thisWeek),
    ]
    preferences.keep(SessionFilter(chosen, text: "login"), host: "a")
    #expect(preferences.filter == SessionFilter(chosen) && preferences.host == "a")
    preferences.keep(SessionFilter(text: "login"), host: "a")
    #expect(defaults.object(forKey: SessionFilterPreferences.key) == nil)
    defaults.set(Data("[{\"mood\":{}}]".utf8), forKey: SessionFilterPreferences.key)
    #expect(!preferences.filter.isOn)
}

/// A project is the same one wherever its folder is and whatever it's called now: a filter chosen before keeps it.
@Test func aFilterFollowsItsProjectByNumber() throws {
    let app = ProjectRef.at("/p/app")
    let earlier = ProjectRef(id: app.id, name: "old-name", path: "/old/place")
    let listed = try Listed()
    let filter = SessionFilter([.project(.init(earlier))])
    #expect(listed.content([.project(.init(earlier))]).projects.map(\.id) == [app.id])
    #expect(listed.choices(filter).choices(.project).map(\.name) == ["app", "site"], "named as it is now")
}
