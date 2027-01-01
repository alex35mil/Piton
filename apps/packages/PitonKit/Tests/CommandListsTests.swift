import Testing

@testable import PitonKit

/// A host that answers when told to.
@MainActor
private final class Host {
    private(set) var asked = 0
    private var waiting: [CheckedContinuation<[PromptCommand], any Error>] = []
    private(set) lazy var lists = CommandLists { [unowned self] _ in
        asked += 1
        return try await withCheckedThrowingContinuation { waiting.append($0) }
    }

    func answer(_ result: Result<[PromptCommand], any Error>) async throws {
        try await until { !self.waiting.isEmpty }
        waiting.removeFirst().resume(with: result)
    }
}

private let task = [PromptCommand(name: "task", kind: .skill)]
private let new = NewSession(project: .known(1, host: "h"))

@Test @MainActor func aCommandLoadUnderwayIsShared() async throws {
    let host = Host()
    let ahead = Task { try await host.lists.load(for: .target(new.target)) }
    try await until { host.asked == 1 }
    // The box that asked ahead is gone: the one that asks now still gets its answer.
    ahead.cancel()
    var gated = new
    gated.gates.plan.toggle()
    let place = PromptPlace.target(gated.target)
    let typed = Task { try await host.lists.load(for: place) }
    await Task.yield()
    try await host.answer(.success(task))
    #expect(try await typed.value == task)
    #expect(host.asked == 1 && host.lists.kept(for: place) == task)

    var onHost = new
    onHost.runtime = .host
    #expect(host.lists.kept(for: .target(onHost.target)) == nil, "its commands can differ")
}

@Test @MainActor func aFailedCommandLoadLeavesTheLastList() async throws {
    let host = Host()
    let place = PromptPlace.session(7)
    let first = Task { try await host.lists.load(for: place) }
    try await host.answer(.success(task))
    _ = try await first.value
    let second = Task { try await host.lists.load(for: place) }
    try await host.answer(.failure(Connection.RequestError.refused("no node")))
    await #expect(throws: Connection.RequestError.self) { try await second.value }
    #expect(host.asked == 2 && host.lists.kept(for: place) == task)
}
