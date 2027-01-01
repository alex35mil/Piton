import Foundation
import Testing

@testable import PitonKit

private func message(_ id: String, session: SessionKey = 1) -> Store.Outgoing {
    Store.Outgoing(id: id, session: session, text: MessageText(id), mode: .prompt, draft: nil, images: [])
}

private func text(_ key: String, _ text: String, at: UInt64, session: SessionKey = 1) -> UnsavedDraft {
    UnsavedDraft(key: key, target: .session(session), text: MessageText(text), at: at)
}

private func image(_ id: String, draft: String = "box") -> UnsentImage {
    UnsentImage(id: id, draft: draft, target: .session(1), mimeType: "image/png", at: 1)
}

// MARK: The rules

@Test func aTextSaveReplacesItsKeysAndGoesLast() {
    var work = UnsentWork()
    work.save(text("a", "one", at: 1))
    work.attach(image("i1"))
    work.save(text("a", "one two", at: 2))
    #expect(work.entries == [.attach(image("i1")), .text(text("a", "one two", at: 2))])
    // An older save than the kept one is ignored.
    work.save(text("a", "stale", at: 1))
    #expect(work.texts == [text("a", "one two", at: 2)])
}

@Test func aMessageEndsItsSessionsEarlierText() {
    var work = UnsentWork()
    work.save(text("box", "hel", at: 1, session: 1))
    work.save(text("other", "elsewhere", at: 1, session: 2))
    work.send(message("m1", session: 1), at: 2)
    #expect(work.entries == [.text(text("other", "elsewhere", at: 1, session: 2)), .message(message("m1"))])
}

/// An image whose upload never went out is just dropped; one whose upload went out (its reply lost) becomes a removal
/// the host settles either way; one the host had becomes a removal.
@Test func removingAnImageTellsTheHostOnlyWhenItMayHaveIt() {
    var work = UnsentWork()
    work.attach(image("local"))
    #expect(work.remove(image: "local", from: "box") == .local)
    #expect(work.isEmpty)
    work.attach(image("sent"))
    work.markSent(image: "sent", of: "box")
    #expect(work.remove(image: "sent", from: "box") == .queued)
    #expect(work.entries == [.detach(draft: "box", image: "sent")])
    #expect(work.remove(image: "hosted", from: "box") == .queued)
    #expect(work.entries.last == .detach(draft: "box", image: "hosted"))
}

@Test func deliveryGoesOldestFirstAndSkipsFailedMessages() {
    var work = UnsentWork()
    var failed = message("m1")
    failed.state = .failed("refused")
    work.send(failed, at: 1)
    work.attach(image("i1"))
    work.send(message("m2"), at: 2)
    #expect(work.next(on: nil) == .attach(image("i1")))
    work.answered(.attach(image("i1")))
    #expect(work.next(on: nil) == .message(message("m2")))
    work.answered(.message(message("m2")))
    #expect(work.next(on: nil) == nil)
    #expect(work.messages.map(\.id) == ["m1"], "a failed message waits for Retry or Delete")
}

/// A message the host can't have comes back (never written, or refused); one whose send went out stays, to go again.
@Test func onlyAMessageTheHostCantHaveIsWithdrawn() {
    var work = UnsentWork()
    work.send(message("never"), at: 1)
    var written = message("written")
    written.written = true
    work.send(written, at: 2)
    var refused = message("refused")
    refused.written = true
    refused.state = .failed("no such session")
    work.send(refused, at: 3)
    #expect(work.withdraw(message: "never")?.id == "never")
    #expect(work.withdraw(message: "written") == nil, "it may have reached pi")
    #expect(work.withdraw(message: "refused")?.id == "refused")
    #expect(work.withdraw(message: "gone") == nil)
    #expect(work.messages.map(\.id) == ["written"])
}

/// A text save answered is done only while it's the one kept: a newer save made meanwhile stays.
@Test func aNewerTextSaveOutlivesTheOlderOnesAnswer() {
    var work = UnsentWork()
    work.save(text("a", "one", at: 1))
    work.save(text("a", "one two", at: 2))
    work.answered(.text(text("a", "one", at: 1)))
    #expect(work.texts == [text("a", "one two", at: 2)])
}

/// What an earlier run left goes first; its text save for a key saved again since is older, and goes.
@Test func loadedWorkGoesFirst() {
    var work = UnsentWork()
    work.save(text("a", "new", at: 9, session: 2))
    work.send(message("m2"), at: 10)
    var loaded = UnsentWork()
    loaded.send(message("m1"), at: 1)
    loaded.save(text("a", "old", at: 2, session: 2))
    loaded.save(text("b", "kept", at: 3, session: 3))
    work.prepend(loaded)
    #expect(
        work.entries == [
            .message(message("m1")), .text(text("b", "kept", at: 3, session: 3)),
            .text(text("a", "new", at: 9, session: 2)), .message(message("m2")),
        ])
}

/// Messages and images are kept on the device at once; text only when asked, or while it's there already.
@Test func onlyTheRareKindsAreKeptAtOnce() {
    var work = UnsentWork()
    work.send(message("m1"), at: 1)
    work.attach(image("i1"))
    work.save(text("a", "t", at: 2))
    #expect(work.persisted(withText: false, filed: ["b"]).entries == [.message(message("m1")), .attach(image("i1"))])
    #expect(work.persisted(withText: true, filed: []) == work)
    #expect(work.persisted(withText: false, filed: ["a"]) == work)
}

/// A project's number counts on its own host: what's for another one waits.
@Test func whatIsForAnotherHostWaits() {
    var work = UnsentWork()
    let target = NewSession(project: .known(1, host: "a")).target
    let typed = UnsentEntry.text(UnsavedDraft(key: "new", target: target, text: "for a", at: 1))
    let picture = UnsentEntry.attach(UnsentImage(id: "i", draft: "new", target: target, mimeType: "image/png", at: 2))
    work.save(UnsavedDraft(key: "new", target: target, text: "for a", at: 1))
    work.attach(UnsentImage(id: "i", draft: "new", target: target, mimeType: "image/png", at: 2))
    work.send(message("m"), at: 3)
    #expect(work.next(on: "b") == .message(message("m")))
    #expect(work.next(on: nil) == .message(message("m")), "it hasn't said who it is")
    #expect(work.next(on: "a") == typed)
    work.answered(typed)
    #expect(work.next(on: "a") == picture)
}

/// What an earlier run kept by a folder is only here: refused, it stays, each entry by itself, and is tried again. A refusal
/// settles everything else, and removing an image waits for nothing.
@Test func onlyWhatHasJustAFolderStaysWhenItsRefused() {
    var work = UnsentWork()
    let old = NewSession(project: .path("/p/app")).target
    let typed = UnsavedDraft(key: "old", target: old, text: "typed before", at: 1)
    let picture = UnsentImage(id: "i", draft: "old", target: old, mimeType: "image/png", at: 2)
    work.attach(picture)
    work.save(typed)
    let stayed = work.refused(.attach(picture))
    #expect(stayed && work.next(on: "h") == .text(typed), "its text goes on")
    let textStayed = work.refused(.text(typed))
    #expect(textStayed && work.next(on: "h") == nil && work.entries.count == 2)
    let removal = work.remove(image: "hosted", from: "old")
    #expect(removal == .queued && work.next(on: "h") == .detach(draft: "old", image: "hosted"))
    work.answered(.detach(draft: "old", image: "hosted"))
    work.release()
    #expect(work.next(on: "h") == .attach(picture))

    let new = UnsavedDraft(key: "n", target: NewSession(project: .known(1, host: "h")).target, text: "x", at: 1)
    let mine = UnsentImage(id: "m", draft: "n", target: new.target, mimeType: "image/png", at: 2)
    let sessions = text("a", "t", at: 3)
    work.attach(mine)
    work.attach(image("i1"))
    work.save(new)
    work.save(sessions)
    let settled = [
        work.refused(.attach(mine)), work.refused(.attach(image("i1"))), work.refused(.text(new)),
        work.refused(.text(sessions)),
    ]
    #expect(settled == [false, false, false, false])
    #expect(work.entries == [.attach(picture), .text(typed)], "they're gone")
}

// MARK: The file

private func scratch() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "piton-unsent-\(UUID().uuidString)")
}

private let endpoint = Endpoint.remote(url: URL(string: "ws://127.0.0.1:1")!)

@Test func unsentWorkRoundTrips() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    var work = UnsentWork()
    var failed = message("m2")
    failed.state = .failed("refused")
    work.send(message("m1"), at: 1)
    work.send(failed, at: 2)
    try await writer.storeImage("i1", data: Data([1, 2]))
    work.attach(image("i1"))
    _ = work.remove(image: "gone", from: "box")
    work.save(
        UnsavedDraft(
            key: "n", target: NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host).target,
            text: "", at: 3))
    await writer.write(work, version: 1)
    let reader = UnsentWriter(.directory(root), endpoint: endpoint)
    #expect(await reader.load() == .work(work))
    #expect(await reader.image("i1") == Data([1, 2]))
    // Another endpoint keeps its own.
    #expect(await UnsentWriter(.directory(root), endpoint: .local(socket: "/tmp/s")).load() == .none)
}

/// The image files follow the queue: one no entry lists goes, and nothing left removes the folder.
@Test func imageFilesFollowTheQueue() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    try await writer.storeImage("i1", data: Data([1]))
    var work = UnsentWork()
    work.attach(image("i1"))
    await writer.write(work, version: 1)
    #expect(await writer.image("i1") != nil)
    work.answered(.attach(image("i1")))
    await writer.write(work, version: 2)
    #expect(await writer.image("i1") == nil)
    let folder = try #require(UnsentStorage.directory(root).folder(for: endpoint))
    #expect(!FileManager.default.fileExists(atPath: folder.path))
}

/// An image stored but not in a written queue yet survives an older queue's write: its entry is on its way.
@Test func aFreshImageSurvivesAnOlderWrite() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    var older = UnsentWork()
    older.send(message("m1"), at: 1)
    try await writer.storeImage("i1", data: Data([1]))
    await writer.write(older, version: 1)
    #expect(await writer.image("i1") != nil)
    await writer.discardImage("i1")
    #expect(await writer.image("i1") == nil)
}

@Test func unreadableUnsentWorkIsSetAside() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let folder = try #require(UnsentStorage.directory(root).folder(for: endpoint))
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    for contents in ["not json", #"{"version":99,"entries":[]}"#] {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data(contents.utf8).write(to: folder.appending(path: "queue.json"))
        let writer = UnsentWriter(.directory(root), endpoint: endpoint)
        #expect(await writer.load() == .setAside, "\(contents)")
        #expect(!FileManager.default.fileExists(atPath: folder.path))
        #expect(await writer.load() == .none)
    }
    let aside = try FileManager.default.contentsOfDirectory(atPath: root.path).filter { $0.contains(".unreadable-") }
    #expect(aside.count == 2)
}

// MARK: A queue from before reviewers were a list, and projects had numbers

/// The entries as the app from before wrote them, each on its own.
private enum OldQueue {
    static let message =
        #"{"message":{"_0":{"at":1,"draft":"s","id":"m","images":[],"mode":"prompt","place":{"conversation":{}},"route":{"session":{}},"session":4,"state":{"sending":{}},"text":[{"text":"sent"}],"written":false}}}"#
    static let failedMessage =
        #"{"message":{"_0":{"at":1,"draft":"s","id":"f","images":[],"mode":"prompt","place":{"conversation":{}},"route":{"session":{}},"session":4,"state":{"failed":{"_0":"no session"}},"text":[{"text":"refused"}],"written":true}}}"#
    static let image =
        #"{"attach":{"_0":{"at":2,"draft":"new","id":"i","mimeType":"image\/png","sent":false,"target":\#(target(fixed))}}}"#
    static let fixedText =
        #"{"text":{"_0":{"at":3,"key":"new","target":\#(target(fixed)),"text":[{"text":"a new session"}]}}}"#
    static let followText =
        #"{"text":{"_0":{"at":4,"key":"other","target":\#(target(#"{"kind":"follow"}"#)),"text":[{"text":"another"}]}}}"#
    static let sessionText =
        #"{"text":{"_0":{"at":5,"key":"s","target":{"kind":"session","session":4},"text":[{"text":"typed after"}]}}}"#
    static let detach = #"{"detach":{"draft":"s","image":"gone"}}"#

    private static let fixed = #"{"kind":"fixed","model":{"id":"b","provider":"p"},"thinking":"low"}"#

    static func target(_ reviewer: String) -> String {
        #"{"checkout":{"kind":"source"},"choice":{"model":"p\/a","reviewer":\#(reviewer),"thinking":"high"},"gates":{"plan":false,"ship":true,"submit":true},"kind":"new_session","project":"\/p\/app","runtime":"host"}"#
    }

    /// As written once reviewers were a list, still with the project's folder.
    static let listText =
        #"{"text":{"_0":{"at":7,"key":"later","target":{"checkout":{"kind":"source"},"choice":{"model":"p\/a","reviewers":[\#(fixed)],"thinking":"high"},"gates":{"plan":false,"ship":true,"submit":true},"kind":"new_session","project":"\/p\/app","runtime":"host"},"text":[{"text":"a later one"}]}}}"#

    static func file(_ entries: [String]) -> Data {
        Data(#"{"entries":[\#(entries.joined(separator: ","))],"version":2}"#.utf8)
    }
}

private func newSession(_ reviewer: Reviewer) -> DraftTarget {
    .newSession(
        NewSession(
            project: .path("/p/app"), checkout: .source, runtime: .host,
            choice: ModelChoice(model: .pattern("p/a"), thinking: .high, reviewer: reviewer)))
}

private let fixedReviewer = Reviewer.fixed(.exact(ModelRef(provider: "p", id: "b")), .low)

/// What `OldQueue`'s entries say, in their order.
private let oldEntries: [UnsentEntry] = [
    .message(Store.Outgoing(id: "m", session: 4, text: "sent", mode: .prompt, draft: "s", images: [], at: 1)),
    .attach(UnsentImage(id: "i", draft: "new", target: newSession(fixedReviewer), mimeType: "image/png", at: 2)),
    .text(UnsavedDraft(key: "new", target: newSession(fixedReviewer), text: "a new session", at: 3)),
    .text(UnsavedDraft(key: "other", target: newSession(.follow(nil)), text: "another", at: 4)),
    .text(UnsavedDraft(key: "s", target: .session(4), text: "typed after", at: 5)),
    .detach(draft: "s", image: "gone"),
    .text(UnsavedDraft(key: "later", target: newSession(fixedReviewer), text: "a later one", at: 7)),
]

/// Puts a queue file and the image `i` where the app from before left them.
private func leave(_ queue: Data, in root: URL) throws -> URL {
    let folder = try #require(UnsentStorage.directory(root).folder(for: endpoint))
    try FileManager.default.createDirectory(
        at: folder.appending(path: "images"), withIntermediateDirectories: true)
    try queue.write(to: folder.appending(path: "queue.json"))
    try Data([7]).write(to: folder.appending(path: "images/i"))
    return folder
}

/// Nothing of it is lost: messages, images, texts, and the project and reviewer a new session was to have. Loading leaves the file as
/// it was, so an app that quits before its next save finds the same again.
@Test func aQueueFromBeforeIsConverted() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let queue = OldQueue.file([
        OldQueue.message, OldQueue.image, OldQueue.fixedText, OldQueue.followText, OldQueue.sessionText,
        OldQueue.detach, OldQueue.listText,
    ])
    let folder = try leave(queue, in: root)
    for _ in 0..<2 {
        let writer = UnsentWriter(.directory(root), endpoint: endpoint)
        #expect(await writer.load() == .work(UnsentWork(entries: oldEntries)))
        #expect(await writer.image("i") == Data([7]))
        #expect(try Data(contentsOf: folder.appending(path: "queue.json")) == queue)
    }
    // Saved once, it's in the new form.
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    await writer.write(UnsentWork(entries: oldEntries), version: 1)
    let saved = try String(contentsOf: folder.appending(path: "queue.json"), encoding: .utf8)
    #expect(saved.contains(#""reviewers""#) && !saved.contains(#""reviewer""#))
    #expect(await writer.load() == .work(UnsentWork(entries: oldEntries)))
    #expect(await writer.image("i") == Data([7]))
}

@Test func oldAndNewEntriesLoadFromOneQueue() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let encoded = try JSONEncoder().encode(oldEntries[3])
    _ = try leave(OldQueue.file([OldQueue.fixedText, String(decoding: encoded, as: UTF8.self)]), in: root)
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    #expect(await writer.load() == .work(UnsentWork(entries: [oldEntries[2], oldEntries[3]])))
}

/// One entry that can't be converted: the whole queue is set aside as it was, with its images.
@Test func aQueueThatCantBeConvertedIsSetAsideWhole() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let unknown =
        #"{"text":{"_0":{"at":6,"key":"x","target":\#(OldQueue.target(#"{"kind":"future"}"#)),"text":[{"text":"x"}]}}}"#
    let queue = OldQueue.file([OldQueue.message, OldQueue.fixedText, unknown])
    _ = try leave(queue, in: root)
    #expect(await UnsentWriter(.directory(root), endpoint: endpoint).load() == .setAside)
    let aside = try #require(
        try FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil).first)
    #expect(aside.lastPathComponent.contains(".unreadable-"))
    #expect(try Data(contentsOf: aside.appending(path: "queue.json")) == queue)
    #expect(try Data(contentsOf: aside.appending(path: "images/i")) == Data([7]))
}

/// What has no model choice is written as before, so the app from before still reads a queue of it. A refused message is what
/// can stay there once a new session's draft was delivered.
@Test func entriesWithoutAChoiceKeepTheirForm() async throws {
    let encoder = JSONEncoder()
    encoder.outputFormatting = .sortedKeys
    let failed = UnsentEntry.message(
        Store.Outgoing(
            id: "f", session: 4, text: "refused", mode: .prompt, draft: "s", images: [], at: 1,
            state: .failed("no session"), written: true))
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let folder = try leave(OldQueue.file([OldQueue.failedMessage, OldQueue.image, OldQueue.fixedText]), in: root)
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    guard case .work(var work) = await writer.load() else { throw CancellationError() }
    for entry in [oldEntries[1], oldEntries[2]] { work.answered(entry) }
    await writer.write(work, version: 1)
    let left = try JSONDecoder().decode(JSON.self, from: Data(contentsOf: folder.appending(path: "queue.json")))
    #expect(try left == JSONDecoder().decode(JSON.self, from: OldQueue.file([OldQueue.failedMessage])))
    for (entry, old) in [
        (failed, OldQueue.failedMessage),
        (oldEntries[0], OldQueue.message), (oldEntries[4], OldQueue.sessionText), (oldEntries[5], OldQueue.detach),
    ] {
        #expect(String(decoding: try encoder.encode(entry), as: UTF8.self) == old)
    }
}

/// A burst of writes ends with the latest on disk, whatever order the writer runs them in.
@Test func theLatestWriteWins() async throws {
    let root = scratch()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = UnsentWriter(.directory(root), endpoint: endpoint)
    var work = UnsentWork()
    var snapshots: [(UInt64, UnsentWork)] = []
    for index in 0..<50 {
        work.send(message("m\(index)"), at: UInt64(index))
        snapshots.append((UInt64(index + 1), work))
    }
    // The newest first, then the rest: the older ones arriving late are skipped.
    for (version, snapshot) in snapshots.reversed() { await writer.write(snapshot, version: version) }
    #expect(await UnsentWriter(.directory(root), endpoint: endpoint).load() == .work(work))
}

@Test func memoryStorageWritesNothing() async {
    let writer = UnsentWriter(.memory, endpoint: endpoint)
    var work = UnsentWork()
    work.send(message("m1"), at: 1)
    await writer.write(work, version: 1)
    #expect(await writer.load() == .none)
}
