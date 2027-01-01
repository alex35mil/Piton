import Foundation
import Testing

@testable import PitonKit

// MARK: The rule

@Test func aQuietConnectionIsProbedAfterIdle() {
    let liveness = Liveness()
    let heard = ContinuousClock.now
    #expect(
        liveness.next(now: heard, heard: heard, waitingSince: nil, busyUntil: nil) == .wait(until: heard + .seconds(5)))
    #expect(liveness.next(now: heard + .seconds(5), heard: heard, waitingSince: nil, busyUntil: nil) == .probe)
}

@Test func aRequestWithNothingHeardSinceIsProbedWhenOverdue() {
    let liveness = Liveness()
    let heard = ContinuousClock.now
    let sent = heard + .seconds(1)
    #expect(
        liveness.next(now: sent, heard: heard, waitingSince: sent, busyUntil: nil) == .wait(until: sent + .seconds(3)))
    #expect(liveness.next(now: sent + .seconds(3), heard: heard, waitingSince: sent, busyUntil: nil) == .probe)
    // Something heard after the request was sent: the connection is alive, the reply is just slow.
    let later = sent + .seconds(2)
    #expect(
        liveness.next(now: later, heard: later, waitingSince: sent, busyUntil: nil) == .wait(until: later + .seconds(5))
    )
}

@Test func aLargeTransferHoldsTheProbeBack() {
    let liveness = Liveness()
    let heard = ContinuousClock.now
    let busy = heard + .seconds(60)
    #expect(
        liveness.next(now: heard + .seconds(10), heard: heard, waitingSince: heard, busyUntil: busy)
            == .wait(until: busy))
    #expect(liveness.next(now: busy, heard: heard, waitingSince: heard, busyUntil: busy) == .probe)
    // 20 MB at the slowest rate a working connection keeps: about five minutes.
    #expect(liveness.allowance(forWriting: 20 * 1024 * 1024) == .seconds(320))
}

// MARK: The connection

private func connect(_ transport: FakeTransport, _ liveness: Liveness = fastLiveness) async throws -> Connection {
    try await Connection(transport: transport, client: "test", device: .iphone, liveness: liveness)
}

@Test func aSilentConnectionIsClosed() async throws {
    let transport = FakeTransport()
    let connection = try await connect(transport, patientLiveness)
    await transport.setSilent(true)
    var ended = false
    var sawUnresponsive = false
    for await event in connection.events {
        if case .unresponsive = event { sawUnresponsive = true }
    }
    ended = true
    #expect(ended && sawUnresponsive)
    #expect(await transport.probes >= 1)
    #expect(await connection.isOpen == false)
}

/// What `session.create` came to: a session, the parent's chat an Epic's first prompt went to, or the trust question.
@Test func creationRepliesAreReadAsTheDaemonSendsThem() async throws {
    let transport = FakeTransport { type, _ in
        type == "session.create" ? .ok(.object(["chat": .integer(7)])) : .ok(.object([:]))
    }
    let connection = try await connect(transport)
    let target = DraftTarget.newSession(
        NewSession(project: .known(1, host: "h"), checkout: .source, runtime: .host, item: nil))
    let outcome = try await connection.create(draft: "d1", expected: target)
    #expect(outcome == .chat(7))
    #expect(outcome.created == nil, "no session: the chat has it")
    #expect(throws: Connection.RequestError.self) { try outcome.session() }
    await connection.close()
}

@Test func anAnsweringConnectionStaysOpen() async throws {
    let transport = FakeTransport()
    let connection = try await connect(transport)
    // Waited for, not timed: with the whole suite running, a probe can come late.
    try await until("probed twice while quiet") { await transport.probes >= 2 }
    #expect(await connection.isOpen)
    await connection.close()
}

@Test func linesCountAsLife() async throws {
    let transport = FakeTransport()
    // Lines come well within idle, for longer than idle in all.
    var liveness = fastLiveness
    liveness.idle = .seconds(4)
    let connection = try await connect(transport, liveness)
    for _ in 0..<22 {
        await transport.push(emptySessions)
        try await Task.sleep(for: .milliseconds(200))
    }
    #expect(await transport.probes == 0, "the daemon kept talking: no probe needed")
    await connection.close()
}

@Test func aRequestLostAfterItWasWrittenIsUnconfirmed() async throws {
    let transport = FakeTransport { _, _ in .none }
    let connection = try await connect(transport)
    let request = Task { try await connection.send(.projectsList) }
    try await until { await transport.count("projects.list") == 1 }
    await transport.reset()
    await #expect(throws: Connection.RequestError.unconfirmed) { try await request.value }
}

@Test func aRequestOnAClosedConnectionIsNotSent() async throws {
    let transport = FakeTransport()
    let connection = try await connect(transport)
    await transport.reset()
    for await _ in connection.events {}
    await #expect(throws: Connection.RequestError.notSent) { try await connection.send(.projectsList) }
}

@Test func anOverdueReplyProbesAndALiveConnectionKeepsWaiting() async throws {
    let transport = FakeTransport { type, _ in type == "projects.list" ? .none : .ok(.object([:])) }
    let connection = try await connect(transport)
    let request = Task { try await connection.send(.projectsList) }
    try await until { await transport.probes >= 1 }
    #expect(await connection.isOpen, "the probe was answered: the request keeps waiting")
    request.cancel()
    await connection.close()
}

/// A large upload holds the probe back (a ping waits behind the message being written): a pong that comes only once it's
/// through doesn't close the connection.
@Test func aSlowLargeSendIsNotADrop() async throws {
    let transport = FakeTransport { _, _ in .none }
    // 256 B/s: a 2 KiB message holds the probe for 8 seconds. Without the hold, the request would be overdue 60 ms
    // after it's written. Idle is long: the write's hold and its overdue clock start together, but a write loop the test
    // pool schedules late mustn't meet a short idle probe first.
    let liveness = Liveness(
        idle: .seconds(8), overdue: .milliseconds(60), answer: .milliseconds(60),
        replaceAfter: .milliseconds(30), minimumRate: 256, largeReply: .milliseconds(100))
    let connection = try await connect(transport, liveness)
    let big = Request.draftSave(
        key: "k", target: .session(1), text: MessageText(String(repeating: "x", count: 2 * 1024)), at: 1)
    let request = Task { try await connection.send(big) }
    // Longer than the 500 ms the connection may sleep between its checks.
    try await Task.sleep(for: .seconds(1))
    #expect(await transport.probes == 0, "held back by the transfer's allowance")
    #expect(await connection.isOpen)
    request.cancel()
    await connection.close()
}

/// The phone, 2026-12-11 11:18:57: the connection died just after a request whose reply could be an image. On a
/// transport that reports bytes, the image's flat allowance doesn't hold the check back: silence is noticed as usual.
@Test func aLargeReplyDoesNotHideADeadConnectionWhenBytesAreReported() async throws {
    let transport = FakeTransport { _, _ in .none }
    await transport.advance(sent: 100, received: 100)
    let liveness = Liveness(
        idle: .milliseconds(100), overdue: .milliseconds(60), answer: .milliseconds(60),
        replaceAfter: .milliseconds(30), unresponsiveAfter: .milliseconds(30), largeReply: .seconds(60))
    let connection = try await connect(transport, liveness)
    let request = Task { try await connection.send(.sessionImage(1, image: 2)) }
    await transport.setSilent(true)
    let started = ContinuousClock.now
    for await _ in connection.events {}
    #expect(started.duration(to: .now) < .seconds(30), "noticed without waiting out the image's 60 s")
    request.cancel()
}

/// On a transport that has reported bytes, a slow large write whose counts don't move while it's written still isn't
/// taken for a drop before its allowance runs out.
@Test func aSlowLargeWriteKeepsItsAllowanceWhenBytesAreReported() async throws {
    let transport = FakeTransport { _, _ in .none }
    await transport.advance(sent: 100, received: 100)
    // 256 B/s: a 2 KiB message holds the probe for 8 seconds. Idle is as long, for a write loop scheduled late.
    let liveness = Liveness(
        idle: .seconds(8), overdue: .milliseconds(60), answer: .milliseconds(60),
        replaceAfter: .milliseconds(30), unresponsiveAfter: .milliseconds(30), minimumRate: 256,
        largeReply: .milliseconds(100))
    let connection = try await connect(transport, liveness)
    let big = Request.draftSave(
        key: "k", target: .session(1), text: MessageText(String(repeating: "x", count: 2 * 1024)), at: 1)
    let request = Task { try await connection.send(big) }
    // Longer than the 500 ms the connection may sleep between its checks.
    try await Task.sleep(for: .seconds(1))
    #expect(await transport.probes == 0, "held back by the write's allowance")
    #expect(await connection.isOpen)
    request.cancel()
    await connection.close()
}

@Test func transferProgressCountsAsLife() async throws {
    let transport = FakeTransport()
    // Bytes move well within idle, for longer than idle in all.
    var liveness = fastLiveness
    liveness.idle = .seconds(4)
    let connection = try await connect(transport, liveness)
    for _ in 0..<22 {
        await transport.advance(sent: 1024)
        try await Task.sleep(for: .milliseconds(200))
    }
    #expect(await transport.probes == 0, "bytes kept moving")
    await connection.close()
}

@Test func imageRepliesHoldTheProbeBack() {
    #expect(Request.sessionImage(1, image: 2).hasLargeReply)
    #expect(Request.draftImage(key: "k", image: "i").hasLargeReply)
    #expect(!Request.projectsList.hasLargeReply)
}
