import Foundation
import Testing

@testable import PitonKit

// The host's drafts over a store and a fake transport: what it sent before it answered a request never takes a box back to an
// older draft, and each box follows what's newer.

/// A host as its answers and lines show it: the test says what each request answers, and pushes the drafts and lists.
@MainActor
private final class Host {
    let store: Store
    private let connector: FakeConnector
    private var pushed: Int64 = 1
    var connections: Int { connector.transports.count }
    var transport: FakeTransport { connector.last! }

    /// Connected, with session 1's box holding `draft`, at the host's count `revision`.
    init(
        _ draft: Fields? = nil, drafts: [Fields] = [], revision: Int64,
        answer: @escaping @Sendable (String, JSON) -> FakeTransport.Answer
    ) async throws {
        let all = allDrafts(draft, drafts, revision: revision)
        let first = listLine("first", hasDraft: draft != nil)
        let connector = FakeConnector {
            let transport = FakeTransport()
            await transport.setAnswer { type, json in
                guard type == "sessions.subscribe" else { return answer(type, json) }
                Task {
                    await transport.push(all.json)
                    await transport.push(first.json)
                    if let state = try? stateLine("h") { await transport.push(state) }
                }
                return ok([:])
            }
            return transport
        }
        let store = Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "test", device: .iphone,
            connector: connector.connector(fastLiveness), unsent: .memory)
        store.start()
        try await until { store.entry(1)?.title == "first" && store.daemon?.hostID == "h" }
        self.store = store
        self.connector = connector
    }

    /// All the host's drafts come, session 1's and the new sessions', and the store shows them.
    func push(_ draft: Fields? = nil, drafts: [Fields] = [], revision: Int64) async throws {
        await transport.push(allDrafts(draft, drafts, revision: revision).json)
        try await list(hasDraft: draft != nil)
    }

    /// One draft's change comes: `what` is the draft, or that it's gone.
    func change(_ what: [String: Fields], revision: Int64) async throws {
        await transport.push(
            Fields.object(what.merging(["type": "draft", "revision": .integer(revision)]) { $1 }).json)
        try await list()
    }

    /// A list comes, with `session` alone, a chat's when `inChat`: what came before it is shown by then.
    func list(
        _ session: Int64 = 1, titled title: String? = "list", hasDraft: Bool = false, inChat: Bool = false
    ) async throws {
        pushed += 1
        await transport.push(
            listLine(title, hasDraft: hasDraft, session: session, inChat: inChat, at: pushed).json)
        try await until { store.entry(SessionKey(session))?.updatedAt == UInt64(pushed) }
    }

    /// Session 1's prompt box and its images, as its screen opens them.
    func box() -> (draft: PromptDraft, images: DraftImages) {
        let host = store.draft(of: 1)
        let draft = PromptDraft(store: store, target: .session(1), key: host?.key ?? "mine", existing: host?.text)
        return (draft, DraftImages(store: store, draft: draft, attached: host?.images ?? []))
    }

    /// What the screen does as the store's draft changes.
    func follow(_ box: PromptDraft, _ images: DraftImages? = nil) {
        let host = store.draft(of: 1)
        box.follow(session: host.map { HostDraft(key: $0.key, text: $0.text) })
        images?.follow(host?.images)
    }
}

/// JSON as a test writes it.
private struct Fields: Sendable, ExpressibleByStringLiteral, ExpressibleByIntegerLiteral, ExpressibleByBooleanLiteral,
    ExpressibleByArrayLiteral, ExpressibleByDictionaryLiteral
{
    let json: JSON
    init(_ json: JSON) { self.json = json }
    init(stringLiteral value: String) { json = .string(value) }
    init(integerLiteral value: Int64) { json = .integer(value) }
    init(booleanLiteral value: Bool) { json = .bool(value) }
    init(arrayLiteral elements: Fields...) { json = .array(elements.map(\.json)) }
    init(dictionaryLiteral elements: (String, Fields)...) {
        json = .object(Dictionary(elements.map { ($0, $1.json) }) { $1 })
    }

    static func string(_ value: String) -> Fields { Fields(.string(value)) }
    static func integer(_ value: Int64) -> Fields { Fields(.integer(value)) }
    static func array(_ values: [Fields]) -> Fields { Fields(.array(values.map(\.json))) }
    static func object(_ values: [String: Fields]) -> Fields { Fields(.object(values.mapValues(\.json))) }
}

private func ok(_ data: Fields) -> FakeTransport.Answer { .ok(data.json) }

private func allDrafts(_ draft: Fields?, _ drafts: [Fields], revision: Int64) -> Fields {
    ["type": "drafts", "drafts": .array((draft.map { [$0] } ?? []) + drafts), "revision": .integer(revision)]
}

private func listLine(
    _ title: String?, hasDraft: Bool, session key: Int64 = 1, inChat: Bool = false, at: Int64 = 1
) -> Fields {
    var session: [String: Fields] = [
        "key": .integer(key), "draft": Fields(.bool(hasDraft)), "kind": "session", "project": project,
        "runtime": "sandbox", "reviewers": [["kind": "follow"]],
        "gates": Fields(Gates.defaults.json), "created_at": 1, "updated_at": .integer(at),
        "checkout": ["kind": "worker", "name": "w"], "state": "live", "status": "idle", "active_at": 0, "clients": 0,
    ]
    session["title"] = title.map(Fields.string)
    guard inChat else { return ["type": "sessions", "groups": [], "sessions": [.object(session)]] }
    let chat: Fields = [
        "chat": 3, "subject": ["kind": "project", "project": project], "name": "app's agent", "favorite": false,
        "models": ["chosen": ["kind": "default"], "default": ["reviewers": [["kind": "follow"]]]],
        "session": .object(session),
    ]
    return ["type": "sessions", "groups": [], "sessions": [], "chats": [chat]]
}

private let target: Fields = ["kind": "session", "session": 1]
/// As the host names it: with session 1, and with a new session's draft.
private let project: Fields = ["id": 1, "name": "app", "path": "/p/app"]

private func draft(
    _ text: MessageText, key: String = "mine", images: [String] = [], for target: Fields = target, at: Int64 = 1
) -> Fields {
    var draft: [String: Fields] = [
        "key": .string(key), "text": Fields(text.json), "updated_at": .integer(at), "target": target,
        "images": .array(images.map { ["id": .string($0), "mime_type": "image/png", "size": 1] }),
    ]
    if target.json["kind"]?.string == "new_session" { draft["project"] = project }
    return .object(draft)
}

/// Keeps each save as it comes, the first at `revision`.
private func keeping(from revision: Int64) -> @Sendable (String, JSON) -> FakeTransport.Answer {
    let count = Counter(revision - 1)
    return { type, request in
        guard type == "draft.save", let key = request["draft"]?.string else { return ok([:]) }
        let revision = count.next()
        guard let text = request["text"], text.array?.isEmpty == false else {
            return ok(["gone": ["draft": .string(key), "session": 1], "revision": .integer(revision)])
        }
        let at = Fields(request["at"] ?? .integer(0))
        return ok([
            "draft": ["key": .string(key), "text": Fields(text), "updated_at": at, "target": target],
            "revision": .integer(revision),
        ])
    }
}

private final class Counter: @unchecked Sendable {
    // @unchecked: under `lock`.
    private let lock = NSLock()
    private var count: Int64
    init(_ count: Int64) { self.count = count }
    func next() -> Int64 {
        lock.withLock {
            count += 1
            return count
        }
    }
}

/// The save is answered, then what the host sent before it comes with the older text, or with no draft.
@Test @MainActor func aSavedBoxNeverGoesBackToAnOlderDraft() async throws {
    let host = try await Host(draft("Fix"), revision: 4, answer: keeping(from: 5))
    let box = host.box().draft
    box.edit("Fix the login")
    #expect(await box.commit() == .saved)
    #expect(host.store.draft(of: 1)?.text == "Fix the login", "at once, before any line")
    try await host.push(draft("Fix"), revision: 4)
    host.follow(box)
    #expect(box.text == "Fix the login")
    try await host.push(nil, revision: 3)
    host.follow(box)
    #expect(box.text == "Fix the login" && box.state == .synced(onHost: true))
    // A box opened meanwhile has it too.
    #expect(host.box().draft.text == "Fix the login")
    // The line with the save, then another device's newer text, whose clock is far behind.
    try await host.push(draft("Fix the login", at: 9), revision: 5)
    host.follow(box)
    #expect(box.text == "Fix the login")
    try await host.push(draft("Fix the logout", at: 2), revision: 6)
    host.follow(box)
    #expect(box.text == "Fix the logout")
}

@Test @MainActor func textTypedSinceTheSaveStaysThroughAnOlderDraft() async throws {
    let host = try await Host(draft("a"), revision: 1, answer: keeping(from: 2))
    let box = host.box().draft
    box.edit("ab")
    #expect(await box.commit() == .saved)
    box.edit("abc")
    try await host.push(draft("a"), revision: 1)
    host.follow(box)
    #expect(box.text == "abc" && box.state == .edited(onHost: true))
    #expect(await box.commit() == .saved)
    #expect(host.store.draft(of: 1)?.text == "abc")
}

@Test @MainActor func aDraftDuringTheSaveChangesNothingInTheBox() async throws {
    let host = try await Host(draft("a"), revision: 1) { type, _ in type == "draft.save" ? .none : ok([:]) }
    let box = host.box().draft
    box.edit("ab")
    let saving = Task { await box.commit() }
    try await until { await host.transport.count("draft.save") == 1 }
    try await host.push(draft("older"), revision: 1)
    host.follow(box)
    #expect(box.text == "ab" && box.state == .saving(onHost: true, again: false))
    // Its answer comes after a line that has it and more: the line is newer.
    try await host.push(draft("theirs"), revision: 3)
    let id = try #require(await host.transport.received.last { $0.type == "draft.save" }?.json["id"])
    let reply: Fields = [
        "type": "reply", "id": Fields(id), "ok": true, "data": ["draft": draft("ab"), "revision": 2],
    ]
    await host.transport.push(reply.json)
    #expect(await saving.value == .saved)
    #expect(host.store.draft(of: 1)?.text == "theirs", "the line was newer than the answer")
}

/// Another device's draft in the same session, replaced by this box's, which is then emptied: a line from before has the
/// first one, under a key this box never named.
@Test @MainActor func anEmptiedBoxStaysEmptyThoughItReplacedAnotherDevicesDraft() async throws {
    let host = try await Host(revision: 4, answer: keeping(from: 6))
    let box = host.box().draft
    box.edit("mine")
    #expect(await box.commit() == .saved)
    box.edit("")
    #expect(await box.commit() == .saved)
    try await host.push(draft("theirs", key: "theirs"), revision: 5)
    host.follow(box)
    #expect(box.text.isEmpty && host.store.draft(of: 1) == nil)
    // Theirs, made since: the box joins it.
    try await host.push(draft("again", key: "theirs"), revision: 8)
    host.follow(box)
    #expect(box.text == "again" && box.key == "theirs")
}

@Test @MainActor func aSentMessagesDraftStaysGone() async throws {
    let host = try await Host(draft("look"), revision: 1) { type, _ in
        type == "session.send" ? ok(["gone": ["draft": "mine", "session": 1], "revision": 2]) : ok([:])
    }
    host.store.send(1, text: "look", draft: "mine", images: ["i1"])
    try await until { host.store.outbox.isEmpty }
    try await host.push(draft("look", images: ["i1"]), revision: 1)
    let (box, images) = host.box()
    #expect(box.text.isEmpty && images.isEmpty, "a box opened now is empty")
}

/// Sent while an image is on its way there: the host has it in the draft until it sends the message, the box doesn't.
@Test @MainActor func anImageOfAMessageOnItsWayDoesntComeBack() async throws {
    let host = try await Host(revision: 1) { type, _ in
        switch type {
        case "draft.attach": ok(["draft": draft("", images: ["i1"]), "revision": 2])
        case "session.send": .none
        default: ok([:])
        }
    }
    let (box, images) = host.box()
    host.store.attach(
        UnsentImage(id: "i1", draft: "mine", target: .session(1), mimeType: "image/png", at: 1), data: Data([1])
    ) { _ in }
    let message = try #require(host.store.send(1, text: "look", draft: "mine", images: ["i1"]))
    images.cleared()
    try await until { await host.transport.count("session.send") == 1 }
    #expect(host.store.draft(of: 1)?.images.map(\.id) == ["i1"], "the host's draft has it")
    host.follow(box, images)
    #expect(images.isEmpty)
    #expect(host.box().images.isEmpty, "opened again before the answer")
    try await host.push(draft("", images: ["i1"]), revision: 2)
    host.follow(box, images)
    #expect(images.isEmpty)
    #expect(host.store.outbox.map(\.id) == [message])
}

@Test @MainActor func anImageStaysAttachedOrRemovedThroughAnOlderDraft() async throws {
    let host = try await Host(draft("a", images: ["i0"]), revision: 1) { type, request in
        switch (type, request["image"]?.string) {
        case ("draft.attach", _): ok(["draft": draft("a", images: ["i0", "i1"]), "revision": 2])
        case ("draft.detach", _): ok(["draft": draft("a", images: ["i1"]), "revision": 3])
        default: ok([:])
        }
    }
    let (box, images) = host.box()
    await images.add([(mimeType: "image/png", data: Data([1]))])
    try await until { images.attached.count == 2 }
    try await host.push(draft("a", images: ["i0"]), revision: 1)
    host.follow(box, images)
    #expect(images.attached.map(\.id) == ["i0", "i1"])
    await images.remove(images.attached[0])
    try await until { host.store.draft(of: 1)?.images.map(\.id) == ["i1"] }
    try await host.push(draft("a", images: ["i0", "i1"]), revision: 2)
    host.follow(box, images)
    #expect(images.attached.map(\.id) == ["i1"])
}

/// A new session's box: its text and choices, then the session made from it.
@Test @MainActor func aNewSessionsDraftNeverGoesBack() async throws {
    let old = NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host)
    var new = old
    new.runtime = .sandbox
    let (before, after) = (Fields(old.target.json), Fields(new.target.json))
    let host = try await Host(drafts: [draft("a", key: "new", for: before)], revision: 1) { type, _ in
        switch type {
        case "draft.save": ok(["draft": draft("ab", key: "new", for: before), "revision": 2])
        case "draft.retarget": ok(["draft": draft("ab", key: "new", for: after), "revision": 3])
        case "session.create": ok(["chat": 3, "gone": ["draft": "new"], "revision": 4])
        default: ok([:])
        }
    }
    let box = PromptDraft(store: host.store, target: old.target, key: "new", existing: "a")
    box.edit("ab")
    box.retarget(new.target)
    #expect(await box.commit() == .saved)
    try await host.push(drafts: [draft("a", key: "new", for: before)], revision: 1)
    #expect(host.store.drafts.map(\.text) == ["ab"] && host.store.drafts.map(\.target) == [new.target])
    #expect(host.store.projects.map { $0.drafts.map(\.key) } == [["new"]], "in its project")
    _ = try await host.store.createSession(draft: "new", expected: new.target)
    #expect(host.store.drafts.isEmpty)
    try await host.push(drafts: [draft("ab", key: "new", for: after)], revision: 3)
    #expect(host.store.drafts.isEmpty, "sent: a line from before doesn't offer it again")
}

/// A project that's only listed for a draft: emptied in its open box, the box still says which project it's for.
@Test @MainActor func anEmptiedDraftsBoxKeepsItsProject() async throws {
    let only = NewSession(project: .known(9, host: "h"), checkout: .source, runtime: .host)
    let host = try await Host(revision: 1) { type, _ in
        type == "draft.save" ? ok(["gone": ["draft": "new"], "revision": 3]) : ok([:])
    }
    guard case .object(var listed) = draft("a", key: "new", for: Fields(only.target.json)).json else { return }
    listed["project"] = .object(["id": .integer(9), "name": .string("site"), "path": .string("/p/site")])
    try await host.push(drafts: [Fields(.object(listed))], revision: 2)
    let box = PromptDraft(store: host.store, target: only.target, key: "new", existing: "a")
    box.edit("")
    #expect(await box.commit() == .saved)
    #expect(host.store.drafts.isEmpty)
    #expect(host.store.project(only.project)?.path == "/p/site" && host.store.projectName(only.project) == "site")
}

/// A save's answer, the line of the same change, and the draft's session: in its project, then the session's.
@Test @MainActor func aSubmittedDraftIsTheSessions() async throws {
    let new = Fields(NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host).target.json)
    let host = try await Host(revision: 1) { type, _ in
        type == "draft.save" ? ok(["draft": draft("ab", key: "new", for: new), "revision": 2]) : ok([:])
    }
    _ = try await host.store.saveDraft(key: "new", target: .session(1), text: "ab", at: 1)
    #expect(host.store.drafts.map(\.key) == ["new"])
    #expect(host.store.projects.map { $0.drafts.map(\.key) } == [["new"]], "in its project before any line")
    try await host.change(["draft": draft("ab", key: "new", for: new)], revision: 2)
    #expect(host.store.drafts.map(\.key) == ["new"], "once")
    try await host.change(["draft": draft("ab", key: "new")], revision: 3)
    #expect(host.store.drafts.isEmpty && host.store.draft(of: 1)?.key == "new")
}

/// Two devices on one draft: the other one's message took it, and its text and images leave this box.
@Test @MainActor func aMessageSentFromAnotherDeviceEmptiesTheBox() async throws {
    let host = try await Host(draft("look", key: "theirs", images: ["i1"]), revision: 1) { _, _ in ok([:]) }
    let (box, images) = host.box()
    #expect(box.text == "look" && images.attached.count == 1)
    try await host.change(["gone": ["draft": "theirs", "session": 1]], revision: 2)
    host.follow(box, images)
    #expect(box.text.isEmpty && images.isEmpty && box.state == .synced(onHost: false))
}

/// A new session's draft open on two devices: sent from the other one it's that session here, deleted there it's empty here.
@Test @MainActor func aNewSessionsBoxFollowsWhatAnotherDeviceDoes() async throws {
    let new = NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host)
    let listed = draft("ab", key: "new", images: ["i1"], for: Fields(new.target.json))
    let host = try await Host(drafts: [listed], revision: 1) { _, _ in ok([:]) }
    func open() -> (PromptDraft, DraftImages) {
        let box = PromptDraft(store: host.store, target: new.target, key: "new", existing: "ab")
        return (box, DraftImages(store: host.store, draft: box, attached: host.store.drafts.first?.images ?? []))
    }
    let (sent, sentImages) = open()
    #expect(sent.follow(host.store.newSessionDraft("new"), images: sentImages) == nil && sent.text == "ab")
    let (deleted, deletedImages) = open()
    let (taken, takenImages) = open()
    // Session 2's now, which the list doesn't have yet: the box keeps what it shows.
    let itsSession: Fields = ["kind": "session", "session": 2]
    try await host.change(["draft": draft("ab", key: "new", images: ["i1"], for: itsSession)], revision: 2)
    #expect(sent.follow(host.store.newSessionDraft("new"), images: sentImages) == nil)
    #expect(sent.text == "ab" && sentImages.attached.count == 1 && sent.target == new.target)
    #expect(host.store.drafts.isEmpty)
    // A parent's chat took it: the session is the chat's, and this box is for something new again.
    try await host.list(2, hasDraft: true, inChat: true)
    #expect(taken.follow(host.store.newSessionDraft("new"), images: takenImages) == nil)
    #expect(taken.text.isEmpty && takenImages.isEmpty && taken.target == new.target)
    try await host.list(2, hasDraft: true)
    #expect(sent.follow(host.store.newSessionDraft("new"), images: sentImages) == 2)
    try await host.change(["gone": ["draft": "new", "session": 2]], revision: 3)
    #expect(deleted.follow(host.store.newSessionDraft("new"), images: deletedImages) == nil)
    #expect(deleted.text.isEmpty && deletedImages.isEmpty && deleted.target == new.target)
}

/// A draft changed on another device, with the same drafts as before: the filter finds the rows by what it says now.
@Test @MainActor func theFilterFindsWhatAnotherDeviceWrote() async throws {
    let new = Fields(NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host).target.json)
    let host = try await Host(draft("alpha"), drafts: [draft("beta", key: "new", for: new)], revision: 1) { _, _ in
        ok([:])
    }
    func found(_ text: String) -> [SessionListRow] {
        SessionListContent(host.store.projects, unfolded: [], shipped: .whole, filter: SessionFilter([], text: text))
            .order
    }
    try await host.list(titled: nil)
    #expect(found("alpha") == [.session(1)] && found("beta") == [.draft("new")])
    #expect(host.store.entry(1)?.displayTitle == "alpha")
    // No list: only what changed.
    for (n, changed) in [draft("gamma"), draft("delta", key: "new", for: new)].enumerated() {
        let line: Fields = ["type": "draft", "draft": changed, "revision": .integer(Int64(n + 2))]
        await host.transport.push(line.json)
    }
    try await until { host.store.drafts.map(\.text) == ["delta"] }
    #expect(found("alpha").isEmpty && found("beta").isEmpty)
    #expect(found("gamma") == [.session(1)] && found("delta") == [.draft("new")])
    #expect(host.store.entry(1)?.displayTitle == "gamma")
}

/// The host started again and counts from the beginning: the new connection's drafts are the newest there are, and what an
/// earlier connection still says changes nothing.
@Test @MainActor func aNewConnectionStartsFromItsOwnDrafts() async throws {
    let host = try await Host(draft("after the restart"), revision: 0, answer: keeping(from: 8))
    let box = host.box().draft
    box.edit("mine")
    #expect(await box.commit() == .saved)
    try await host.push(draft("older"), revision: 7)
    #expect(host.store.draft(of: 1)?.text == "mine")
    let first = try #require(host.store.draftConnection)
    await host.transport.reset()
    // The same first lines as before, at count 0.
    try await until { host.connections == 2 && host.store.entry(1)?.title == "first" }
    #expect(host.store.draft(of: 1)?.text == "after the restart")
    let late: Fields = ["draft": draft("mine"), "revision": 9]
    let answer = try #require(try DraftAnswer(reply: late.json))
    host.store.take(answer, over: first)
    #expect(host.store.draft(of: 1)?.text == "after the restart", "the earlier connection's")
    host.store.take(answer, over: try #require(host.store.draftConnection))
    #expect(host.store.draft(of: 1)?.text == "mine")
    #expect(try DraftAnswer(reply: .object([:])) == nil)
}

/// Two devices type in one box by turns: each change comes as a line, before or after the answer to the same save.
@Test @MainActor func twoDevicesOnOneDraftFollowEachOther() async throws {
    let host = try await Host(draft("a"), revision: 1, answer: keeping(from: 2))
    let box = host.box().draft
    box.edit("ab")
    #expect(await box.commit() == .saved)
    // The same change as a line.
    try await host.change(["draft": draft("ab")], revision: 2)
    host.follow(box)
    #expect(box.text == "ab")
    try await host.change(["draft": draft("abc", at: 1)], revision: 3)
    host.follow(box)
    #expect(box.text == "abc", "theirs, whatever their clock says")
    // An answer that's handled late: what came since stays.
    let late: Fields = ["draft": draft("ab"), "revision": 2]
    host.store.take(try #require(try DraftAnswer(reply: late.json)), over: try #require(host.store.draftConnection))
    #expect(host.store.draft(of: 1)?.text == "abc")
    // Another device's box under its own key takes the session's one draft.
    try await host.change(["draft": draft("theirs", key: "theirs")], revision: 4)
    host.follow(box)
    #expect(box.text == "theirs" && box.key == "theirs")
    try await host.change(["gone": ["draft": "mine"]], revision: 5)
    #expect(host.store.draft(of: 1)?.key == "theirs", "the other key's end isn't its")
}
