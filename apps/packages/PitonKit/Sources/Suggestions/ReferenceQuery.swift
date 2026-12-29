import Foundation

/// What a message in a prompt box can reference: the checkout's files, and the project's other agents.
public struct ReferenceChoices: Sendable, Hashable {
    public let files: [String]
    public let agents: [ListedAgent]

    public init(files: [String], agents: [ListedAgent]) {
        self.files = files
        self.agents = agents
    }
}

/// The reference being typed: an `@` that starts a word, and what follows it up to the caret.
public struct ReferenceQuery: Sendable, Hashable {
    /// What's typed to find it: a file's name or path, or an agent's name, item, or worker.
    public let text: String

    /// Nil when the end of `text`, what's before the caret, isn't one: no `@` starts its last word (`name@host` has one inside).
    public init?(before text: String) {
        let word = text.suffix(while: { !$0.isWhitespace })
        let starts = word.indices.first { word[$0] == "@" && word[..<$0].last.map(Self.opens) ?? true }
        guard let at = starts else { return nil }
        self.text = String(word[word.index(after: at)...])
    }

    /// Whether a word can start right after `character`.
    private static func opens(_ character: Character) -> Bool { "([{<\"'`“‘«".contains(character) }

    private enum Choice {
        case file(String)
        case agent(ListedAgent)

        var title: String {
            switch self {
            case .file(let path): FileSearch.name(path)
            case .agent(let agent): agent.name
            }
        }

        var keywords: [String] {
            switch self {
            case .file(let path): [path]
            case .agent(let agent): [agent.item?.reference, agent.item?.title, agent.worker].compactMap { $0 }
            }
        }
    }

    /// What matches, best first, an agent before a file that matches as well; nil when cancelled. While nothing is typed: the
    /// agents that run, the files, then the stopped agents.
    public func matches(in choices: ReferenceChoices) -> [Suggestion]? {
        let running = choices.agents.filter(\.runs).map(Choice.agent)
        let stopped = choices.agents.filter { !$0.runs }.map(Choice.agent)
        guard !text.isEmpty else {
            let files = choices.files.prefix(FileSearch.maxFound).map(Choice.file)
            return (running + files + stopped).prefix(FileSearch.maxFound).map(suggestion)
        }
        guard let files = FileSearch.candidates(choices.files, query: text) else { return nil }
        let ranked = FuzzyMatch.rank(
            running + stopped + files.map(Choice.file), query: text, title: \.title, keywords: \.keywords)
        return Task.isCancelled ? nil : ranked.prefix(FileSearch.maxFound).map(suggestion)
    }

    private func suggestion(_ choice: Choice) -> Suggestion {
        switch choice {
        case .file(let path):
            let parts = path.split(separator: "/", omittingEmptySubsequences: false)
            let name = parts.last.map(String.init) ?? path
            let indices = Array(name.indices)
            return Suggestion(
                completion: MessageText([.reference(.file(path: path))]), title: name,
                detail: parts.count > 1 ? .path(parts.dropLast().joined(separator: "/")) : nil, kind: "File",
                matched: text.isEmpty ? [] : FileSearch.highlights(text, path: path).name.map { indices[$0] })
        case .agent(let agent):
            // A session's name starts with its item's reference already.
            let item = agent.item?.reference.flatMap { agent.name.hasPrefix($0) ? nil : $0 }
            let detail = [agent.state.label, item, agent.worker].compactMap { $0 }.joined(separator: " · ")
            let match = FuzzyMatch(text, title: agent.name, keywords: choice.keywords)
            return Suggestion(
                completion: MessageText([.reference(.agent(agent.address, name: agent.name))]), title: agent.name,
                detail: .prose(detail), kind: agent.kind.label, matched: match?.highlights(subtitle: nil).title ?? [])
        }
    }
}

extension ListedAgent {
    fileprivate var runs: Bool {
        switch state {
        case .working, .idle: true
        case .stopped: false
        }
    }
}

extension ListedAgent.Kind {
    /// What a list calls it.
    fileprivate var label: String {
        switch self {
        case .projectChat, .parentChat: "Chat"
        case .thread: "Thread"
        case .session: "Session"
        }
    }
}

extension ListedAgent.State {
    fileprivate var label: String {
        switch self {
        case .working: "Working"
        case .idle: "Idle"
        case .stopped: "Stopped"
        }
    }
}

extension BidirectionalCollection {
    /// The longest end of it whose elements all satisfy `predicate`.
    fileprivate func suffix(while predicate: (Element) -> Bool) -> SubSequence {
        var start = endIndex
        while start > startIndex, predicate(self[index(before: start)]) { start = index(before: start) }
        return self[start...]
    }
}
