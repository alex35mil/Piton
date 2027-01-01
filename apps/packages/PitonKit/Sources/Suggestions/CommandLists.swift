import Foundation

/// The commands prompt boxes offer, by where they're for: each place's last list, for a box to show at once, and the load
/// underway, which everyone who asks meanwhile shares. Before a session runs a list can take the host seconds.
@MainActor
final class CommandLists {
    /// What a list depends on: of a new session, not its model, gates, or item.
    private enum Place: Hashable {
        case session(SessionKey)
        case chat(ChatID)
        case newSession(project: DraftProject, checkout: CheckoutChoice, runtime: SessionRuntime)

        init(_ place: PromptPlace) {
            switch place {
            case .session(let key), .target(.session(let key)): self = .session(key)
            case .chat(let chat): self = .chat(chat)
            case .target(.newSession(let new)):
                self = .newSession(project: new.project, checkout: new.checkout, runtime: new.runtime)
            }
        }
    }

    private var lists: [Place: [PromptCommand]] = [:]
    private var loads: [Place: Task<[PromptCommand], any Error>] = [:]
    private let ask: @MainActor @Sendable (PromptPlace) async throws -> [PromptCommand]

    nonisolated init(ask: @escaping @MainActor @Sendable (PromptPlace) async throws -> [PromptCommand]) {
        self.ask = ask
    }

    /// The last list for `place`; nil before the first.
    func kept(for place: PromptPlace) -> [PromptCommand]? { lists[Place(place)] }

    /// The host's list for `place` now. It goes on when the caller is cancelled; one that fails leaves the last list.
    func load(for place: PromptPlace) async throws -> [PromptCommand] {
        let key = Place(place)
        if let underway = loads[key] { return try await underway.value }
        let load = Task {
            defer { loads[key] = nil }
            let commands = try await ask(place)
            lists[key] = commands
            return commands
        }
        loads[key] = load
        return try await load.value
    }
}
