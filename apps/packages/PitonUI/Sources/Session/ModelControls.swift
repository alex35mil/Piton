import PitonKit
import SwiftUI

/// Where a prompt box's model and thinking level come from, and where a choice goes: a session not running yet saves
/// it with its launch (a new session's draft, a failed first run), a live session tells its pi.
enum ModelSource: Equatable {
    /// A new session's draft: the list is its project's; a choice retargets the draft.
    case draft(DraftTarget)
    /// A failed first run: the list is its project's; a choice is saved for its retry.
    case firstRun(SessionKey, SessionState)
    /// A live session: the list is its pi's; a choice takes effect from the next turn.
    case live(SessionKey)

    var listFor: ModelsFor {
        switch self {
        case .draft(let target): .target(target)
        case .firstRun(let key, _), .live(let key): .session(key)
        }
    }
}

/// The model select and the thinking-level select, for any prompt box. What they show: a live session's model and level
/// from its view state (`current`); otherwise the choice over the list's defaults. The list loads when a select opens,
/// or at once when nothing's shown yet (a new session). `choose` gets a new choice (the caller saves or sends it). The
/// keys (`change_model`, `change_thinking`) open them as a click does.
struct ModelControls: View {
    let store: Store
    let source: ModelSource
    /// The project the session is in: the default model an earlier list named is its own.
    let project: String?
    /// What's chosen: a session not running yet's. A live session passes its pi's model and level.
    let choice: ModelChoice
    /// A live session's model and level, from its view state: shown even before the list loads.
    var current: (model: ModelOption?, thinking: ThinkingLevel?)?
    let choose: (ModelChoice) -> Void
    @State private var list: Load = .idle
    /// The source `list` is for: a reply for another is dropped.
    @State private var listed: ModelSource?
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    enum Load: Equatable {
        case idle
        case loading
        case loaded(ModelList)
        case failed(String)
    }

    var body: some View {
        HStack(spacing: theme.space.xs) {
            PitonSelect(
                selection: selection, options: modelOptions,
                label: ModelMenu.label(
                    current: current, list: list, choice: choice,
                    remembered: project.flatMap { store.modelNames.name(for: choice, project: $0) }
                ).map(SelectLabel.text) ?? .loading,
                icon: .robot,
                title: "Model", opening: actions.promptRequests.model, open: load)
            PitonSelect(
                selection: selection, options: thinkingOptions, label: .text(ModelMenu.title(thinking)),
                icon: .system("ellipsis.bubble"),
                title: "Thinking", opening: actions.promptRequests.thinking, open: load)
        }
        // A session not running yet shows what it would start with, so its list loads at once; a live session's
        // state already says. Another source (a new session's runtime or checkout) has its own list: load it again.
        .task(id: source) {
            list = .idle
            listed = source
            switch source {
            case .draft, .firstRun: load()
            case .live: break
            }
        }
    }

    /// The model shown: a live session's, else the chosen one, else pi's default, as the list names it.
    private var model: ModelOption? {
        if let current { return current.model }
        switch list {
        case .loaded(let list): return list.effective(choice).model
        case .idle, .loading, .failed: return nil
        }
    }

    private var thinking: ThinkingLevel {
        if let current { return current.thinking ?? .off }
        switch list {
        case .loaded(let list): return list.effective(choice).thinking
        case .idle, .loading, .failed: return choice.thinking ?? .off
        }
    }

    private var selection: Binding<ModelChoice> {
        Binding(get: { choice }, set: { choose($0) })
    }

    private var modelOptions: SelectOptions<ModelChoice> { options(\.models) }
    private var thinkingOptions: SelectOptions<ModelChoice> { options(\.levels) }

    private func options(_ key: KeyPath<ModelMenu, SelectOptions<ModelChoice>>) -> SelectOptions<ModelChoice> {
        switch list {
        case .idle, .loading: return .loading
        case .failed(let message): return .failed(message)
        case .loaded(let list):
            return ModelMenu(source: source, choice: choice, list: list, model: model, thinking: thinking)[keyPath: key]
        }
    }

    private func load() {
        switch list {
        case .loading, .loaded: return
        case .idle, .failed: break
        }
        list = .loading
        let asked = source
        Task {
            let loaded: Load
            do {
                loaded = .loaded(try await store.models(for: asked.listFor))
            } catch {
                loaded = .failed(String(describing: error))
            }
            // A reply for a source the box has left behind (the runtime changed meanwhile) is dropped.
            if asked == listed { list = loaded }
        }
    }

}

/// Tab contents for a snapshot of the prompt. A row always carries the complete choice it applies.
struct ModelMenu {
    let source: ModelSource
    let choice: ModelChoice
    let list: ModelList
    let model: ModelOption?
    let thinking: ThinkingLevel

    /// The model select's label, nil while nothing names the model yet: a live session's model; else the listed model
    /// the choice starts with; while the list loads, the name an earlier list gave it (`remembered`), never a configured
    /// name before a list says what it is. A chosen model no list names (or a failed load) shows its qualified name, the
    /// only name there is.
    static func label(
        current: (model: ModelOption?, thinking: ThinkingLevel?)?, list: ModelControls.Load, choice: ModelChoice,
        remembered: String?
    ) -> String? {
        let fallback = remembered ?? choice.model?.qualifiedName ?? "Default model"
        if let current { return current.model?.name ?? fallback }
        switch list {
        case .idle, .loading: return remembered
        case .loaded(let list): return list.effective(choice).model?.name ?? fallback
        case .failed: return fallback
        }
    }

    private func option(
        _ title: String, subtitle: String? = nil, highlighted: Bool? = nil, change: (inout ModelChoice) -> Void
    ) -> SelectOption<
        ModelChoice
    > {
        var next = choice
        change(&next)
        return SelectOption(value: next, title: title, subtitle: subtitle, highlighted: highlighted)
    }

    var models: SelectOptions<ModelChoice> {
        let main = list.models.map { candidate in
            option(
                candidate.name, subtitle: "\(candidate.provider)/\(candidate.id)",
                highlighted: model?.ref == candidate.ref
            ) {
                $0.model = .exact(candidate.ref)
            }
        }
        var reviewers = [
            option("Follow Main") {
                if case .fixed = $0.reviewer { $0.reviewer = .follow(nil) }
            }
        ]
        let reviewer: ModelOption?
        switch choice.reviewer {
        case .follow: reviewer = nil
        case .fixed(let selection, _): reviewer = list.option(for: selection)
        }
        reviewers += list.models.map { candidate in
            let selected = reviewer?.ref == candidate.ref
            return option(candidate.name, subtitle: "\(candidate.provider)/\(candidate.id)", highlighted: selected) {
                if selected, case .fixed(_, let level) = $0.reviewer {
                    $0.reviewer = .fixed(.exact(candidate.ref), level)
                } else {
                    $0.reviewer = .fixed(.exact(candidate.ref), nil)
                }
            }
        }
        var pages = [("Main", main), ("Reviewer", reviewers)]
        switch source {
        case .draft:
            guard !list.profiles.isEmpty else { break }
            let profiles = list.profiles.sorted { $0.key < $1.key }.map { name, profile in
                SelectOption(value: profile, title: name, subtitle: profile.model?.qualifiedName)
            }
            pages.append(("Profiles", profiles))
        case .firstRun(_, let state):
            if case .failed(.first, .title, _, _) = state {
                let titles =
                    [option("Pi Default") { $0.titles = nil }]
                    + list.models.map { candidate in
                        let pattern = "\(candidate.provider)/\(candidate.id)"
                        return option(candidate.name, subtitle: pattern) { $0.titles = pattern }
                    }
                pages.append(("Titles", titles))
            }
        case .live: break
        }
        return .tabs(pages, search: .always)
    }

    var levels: SelectOptions<ModelChoice> {
        let levels = model?.thinking ?? [thinking]
        let main = levels.map { level in
            option(Self.title(level), highlighted: level == thinking) { $0.thinking = level }
        }
        let reviewer: [SelectOption<ModelChoice>]
        switch choice.reviewer {
        case .follow:
            reviewer =
                [option("Follow Main") { $0.reviewer = .follow(nil) }]
                + levels.map { level in
                    option(Self.title(level)) { $0.reviewer = .follow(level) }
                }
        case .fixed(let ref, _):
            reviewer =
                [option("Pi Default") { $0.reviewer = .fixed(ref, nil) }]
                + (list.option(for: ref)?.thinking ?? []).map { level in
                    option(Self.title(level)) { $0.reviewer = .fixed(ref, level) }
                }
        }
        return .tabs([("Main", main), ("Reviewer", reviewer)], search: .never)
    }

    static func title(_ level: ThinkingLevel) -> String {
        switch level {
        case .off: "Thinking off"
        case .minimal: "Minimal"
        case .low: "Low"
        case .medium: "Medium"
        case .high: "High"
        case .xhigh: "Extra high"
        case .max: "Max"
        }
    }
}
