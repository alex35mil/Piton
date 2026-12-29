import Foundation

/// The command being typed: a `/` that starts the message and what follows it up to the caret. pi takes a command only there.
public struct CommandQuery: Sendable, Hashable {
    /// What's typed of its name.
    public let name: String

    /// Nil when `text`, the message before the caret, isn't one: it doesn't start with `/`, or the name is over.
    public init?(before text: String) {
        guard text.first == "/", !text.contains(where: \.isWhitespace) else { return nil }
        name = String(text.dropFirst())
    }

    /// The commands whose name matches, best first; all of them, in their order, while nothing of the name is typed.
    public func matches(in commands: [PromptCommand]) -> [Suggestion] {
        FuzzyMatch.rank(commands, query: name, title: \.name).map { command in
            let title = "/" + command.name
            return Suggestion(
                completion: MessageText(title), title: title, detail: command.description.map { .prose(Self.line($0)) },
                kind: command.kind.label,
                matched: FuzzyMatch(name, title: title)?.highlights(subtitle: nil).title ?? [])
        }
    }

    /// A description on one line: some are written over several.
    private static func line(_ text: String) -> String {
        text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }
}

extension PromptCommand.Kind {
    /// What a list calls it.
    public var label: String {
        switch self {
        case .command: "Command"
        case .prompt: "Prompt"
        case .skill: "Skill"
        }
    }
}
