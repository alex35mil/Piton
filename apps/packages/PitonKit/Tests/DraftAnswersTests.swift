import Foundation
import Testing

@testable import PitonKit

// Session lists that began to build before the host answered about a draft, over a store and a fake transport: no box goes
// back to an older draft, and each follows what's newer.

/// A host as its answers and lists show it: the test says what each request answers, and pushes the lists.
@MainActor
private final class Host {
    let store: Store
    private let connector: FakeConnector
    private var pushed = 0
    var connections: Int { connector.transports.count }
    var transport: FakeTransport { connector.last! }

    /// Connected, with session 1's box holding `draft`, at the host's count `revision`.
    init(
        _ draft: Fields? = nil, drafts: [Fields] = [], revision: Int64,
        answer: @escaping @Sendable (String, JSON) -> FakeTransport.Answer
    ) async throws {
        let first = list("first", draft, drafts: drafts, revision: revision)
        let connector = FakeConnector {
            let transport = FakeTransport()
            await transport.setAnswer { type, json in
                guard type == "sessions.subscribe" else { return answer(type, json) }
                Task {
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

    /// The host's list comes, and the store shows it.
    func push(_ draft: Fields? = nil, drafts: [Fields] = [], revision: Int64) async throws {
        pushed += 1
        let title = "list \(pushed)"
        await transport.push(list(title, draft, drafts: drafts, revision: revision).json)
        try await until { store.entry(1)?.title == title }
    }

    /// Session 1's prompt box and its images, as its screen opens them.
    func box() -> (draft: PromptDraft, images: DraftImages) {
        let host = store.entry(1)?.draft
        let draft = PromptDraft(store: store, target: .session(1), key: host?.key ?? "mine", existing: host?.text)
        return (draft, DraftImages(store: store, draft: draft, attached: host?.images ?? []))
    }

    /// What the screen does as the store's draft changes.
    func follow(_ box: PromptDraft, _ images: DraftImages? = nil) {
        let host = store.entry(1)?.draft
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

private func list(_ title: String, _ draft: Fields?, drafts: [Fields], revision: Int64) -> Fields {
    var session: [String: Fields] = [
        "key": 1, "kind": "session", "project": project, "runtime": "sandbox", "reviewers": [["kind": "follow"]],
        "gates": Fields(Gates.defaults.json), "created_at": 1, "updated_at": 1, "title": .string(title),
        "checkout": ["kind": "worker", "name": "w"], "state": "live", "status": "idle", "active_at": 0, "clients": 0,
    ]
    session["draft"] = draft
    return [
        "type": "sessions", "drafts": .array(drafts), "draft_revision": .integer(revision), "groups": [],
        "sessions": [.object(session)],
    ]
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

/// The bug: the save is answered, then a list from before it comes with the older text, or with no draft.
@Test @MainActor func aSavedBoxNeverGoesBackToAnOlderListsDraft() async throws {
    let host = try await Host(draft("Fix"), revision: 4, answer: keeping(from: 5))
    let box = host.box().draft
    box.edit("Fix the login")
    #expect(await box.commit() == .saved)
    #expect(host.store.entry(1)?.draft?.text == "Fix the login", "at once, before any list")
    try await host.push(draft("Fix"), revision: 4)
    host.follow(box)
    #expect(box.text == "Fix the login")
    try await host.push(nil, revision: 3)
    host.follow(box)
    #expect(box.text == "Fix the login" && box.state == .synced(onHost: true))
    // A box opened meanwhile has it too.
    #expect(host.box().draft.text == "Fix the login")
    // The list with the save, then another device's newer text, whose clock is far behind.
    try await host.push(draft("Fix the login", at: 9), revision: 5)
    host.follow(box)
    #expect(box.text == "Fix the login")
    try await host.push(draft("Fix the logout", at: 2), revision: 6)
    host.follow(box)
    #expect(box.text == "Fix the logout")
}

@Test @MainActor func textTypedSinceTheSaveStaysThroughAnOlderList() async throws {
    let host = try await Host(draft("a"), revision: 1, answer: keeping(from: 2))
    let box = host.box().draft
    box.edit("ab")
    #expect(await box.commit() == .saved)
    box.edit("abc")
    try await host.push(draft("a"), revision: 1)
    host.follow(box)
    #expect(box.text == "abc" && box.state == .edited(onHost: true))
    #expect(await box.commit() == .saved)
    #expect(host.store.entry(1)?.draft?.text == "abc")
}

@Test @MainActor func aListDuringTheSaveChangesNothingInTheBox() async throws {
    let host = try await Host(draft("a"), revision: 1) { type, _ in type == "draft.save" ? .none : ok([:]) }
    let box = host.box().draft
    box.edit("ab")
    let saving = Task { await box.commit() }
    try await until { await host.transport.count("draft.save") == 1 }
    try await host.push(draft("older"), revision: 1)
    host.follow(box)
    #expect(box.text == "ab" && box.state == .saving(onHost: true, again: false))
    // Its answer comes after a list that has it and more: the list is newer.
    try await host.push(draft("theirs"), revision: 3)
    let id = try #require(await host.transport.received.last { $0.type == "draft.save" }?.json["id"])
    let reply: Fields = [
        "type": "reply", "id": Fields(id), "ok": true, "data": ["draft": draft("ab"), "revision": 2],
    ]
    await host.transport.push(reply.json)
    #expect(await saving.value == .saved)
    #expect(host.store.entry(1)?.draft?.text == "theirs", "the list was newer than the answer")
}

/// Another device's draft in the same session, replaced by this box's, which is then emptied: a list from before has the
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
    #expect(box.text.isEmpty && host.store.entry(1)?.draft == nil)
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
    #expect(host.store.entry(1)?.draft?.images.map(\.id) == ["i1"], "the host's draft has it")
    host.follow(box, images)
    #expect(images.isEmpty)
    #expect(host.box().images.isEmpty, "opened again before the answer")
    try await host.push(draft("", images: ["i1"]), revision: 2)
    host.follow(box, images)
    #expect(images.isEmpty)
    #expect(host.store.outbox.map(\.id) == [message])
}

@Test @MainActor func anImageStaysAttachedOrRemovedThroughAnOlderList() async throws {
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
    try await until { host.store.entry(1)?.draft?.images.map(\.id) == ["i1"] }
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
    #expect(host.store.drafts.isEmpty, "sent: a list from before doesn't offer it again")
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

/// The list can have what came after its count: a session made from the draft keeps it.
@Test @MainActor func aSubmittedDraftIsTheSessionsThoughItsAnswerIsNewerThanTheCount() async throws {
    let new = Fields(NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host).target.json)
    let host = try await Host(revision: 1) { type, _ in
        type == "draft.save" ? ok(["draft": draft("ab", key: "new", for: new), "revision": 2]) : ok([:])
    }
    _ = try await host.store.saveDraft(key: "new", target: .session(1), text: "ab", at: 1)
    #expect(host.store.drafts.map(\.key) == ["new"])
    #expect(host.store.projects.map { $0.drafts.map(\.key) } == [["new"]], "in its project before any list")
    try await host.push(draft("ab", key: "new"), revision: 1)
    #expect(host.store.drafts.isEmpty && host.store.entry(1)?.draft?.key == "new")
}

/// The host started again and counts from the beginning: the new connection's list is the newest there is, and what an
/// earlier connection still says changes nothing.
@Test @MainActor func aNewConnectionStartsFromItsOwnList() async throws {
    let host = try await Host(draft("after the restart"), revision: 0, answer: keeping(from: 8))
    let box = host.box().draft
    box.edit("mine")
    #expect(await box.commit() == .saved)
    try await host.push(draft("older"), revision: 7)
    #expect(host.store.entry(1)?.draft?.text == "mine")
    let first = try #require(host.store.draftConnection)
    await host.transport.reset()
    // The same first list as before, at count 0.
    try await until { host.connections == 2 && host.store.entry(1)?.title == "first" }
    #expect(host.store.entry(1)?.draft?.text == "after the restart")
    let late: Fields = ["draft": draft("mine"), "revision": 9]
    let answer = try #require(try DraftAnswer(reply: late.json))
    host.store.take(answer, over: first)
    #expect(host.store.entry(1)?.draft?.text == "after the restart", "the earlier connection's")
    host.store.take(answer, over: try #require(host.store.draftConnection))
    #expect(host.store.entry(1)?.draft?.text == "mine")
    #expect(try DraftAnswer(reply: .object([:])) == nil)
}
