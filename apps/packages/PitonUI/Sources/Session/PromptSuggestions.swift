import PitonKit
import SwiftUI

/// What a prompt box offers for what's typed before the caret: the commands, after a `/` that starts the message
/// (`CommandQuery`), and the files and the project's other agents, after an `@` that starts a word (`ReferenceQuery`). It opens as
/// that's typed, never for moving the caret there, and closes when the caret leaves it, a row is chosen, or Esc or ⌘W is
/// pressed, which holds until another one is started. While it shows, it has ↑, ↓, ↩, ⇥, Esc, and ⌘W before the text and the keymap
/// (`ActionHandler.promptSuggestions`); every other key is the text's.
@MainActor @Observable
final class PromptSuggestions: OverlayKeys {
    /// What's typed that it completes.
    private enum Query: Equatable {
        case command(CommandQuery)
        case reference(ReferenceQuery)

        init?(before text: String) {
            if let command = CommandQuery(before: text) {
                self = .command(command)
            } else if let reference = ReferenceQuery(before: text) {
                self = .reference(reference)
            } else {
                return nil
            }
        }

        /// The end of the text before the caret that a chosen row takes the place of.
        var typed: String {
            switch self {
            case .command(let query): "/" + query.name
            case .reference(let query): "@" + query.text
            }
        }

        /// Whether both complete from the same list.
        func sharesList(with other: Query) -> Bool {
            switch (self, other) {
            case (.command, .command), (.reference, .reference): true
            case (.command, .reference), (.reference, .command): false
            }
        }
    }

    /// What was asked for before the query's rows are there.
    private enum Choice {
        case none
        /// The best row, once they are: ↩ or ⇥ came first.
        case best
    }

    private enum Phase: Equatable {
        case closed
        /// Esc or ⌘W, or a row chosen: closed while the same command or reference is typed on.
        case dismissed
        case open(Query, Choice)
    }

    /// Where a box's lists come from.
    struct Source {
        /// The last commands listed there, by any box.
        let keptCommands: @MainActor () -> [PromptCommand]?
        let commands: @MainActor () async throws -> [PromptCommand]
        let references: @MainActor () async throws -> ReferenceChoices
    }

    /// What the host listed.
    private enum Listed<Entries: Equatable>: Equatable {
        case none
        /// A fresh list is on its way; `kept`, the earlier one, shows meanwhile.
        case loading(kept: Entries?)
        case loaded(Entries)
        case failed(String)

        var entries: Entries? {
            switch self {
            case .loading(let kept): kept
            case .loaded(let entries): entries
            case .none, .failed: nil
            }
        }
    }

    /// The references that match what's typed: found off the main actor, a moment after it's typed.
    private enum Ranking {
        /// The rows are the open query's.
        case done
        /// Nothing matches this, nor will anything match more of it.
        case nothing(ReferenceQuery)
        /// The rows are still an earlier query's.
        case under(Task<Void, Never>)
    }

    private var phase = Phase.closed
    private var commands = Listed<[PromptCommand]>.none
    private var references = Listed<ReferenceChoices>.none
    /// The rows for the open query, with the selection the keys move.
    private var list: SuggestionList?
    private var ranking = Ranking.done
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private let editor: PromptEditor
    @ObservationIgnored private var source: Source

    init(editor: PromptEditor, source: Source) {
        self.editor = editor
        self.source = source
    }

    /// The box is another session's, or one that runs elsewhere: what was listed isn't its own.
    func list(from source: Source) {
        self.source = source
        loading?.cancel()
        stopRanking()
        commands = .none
        references = .none
        list = nil
        switch phase {
        case .open(let query, let choice):
            fetch(query)
            show(query, choice)
        case .closed, .dismissed: break
        }
    }

    /// What it shows; nil when it's closed or nothing matches.
    var content: SuggestionContent? {
        guard case .open(let query, _) = phase else { return nil }
        return switch query {
        case .command: content(commands, loading: "Loading commands…")
        case .reference: content(references, loading: "Loading files and sessions…")
        }
    }

    private func content<Entries>(_ listed: Listed<Entries>, loading: String) -> SuggestionContent? {
        switch listed {
        case .none: .loading(loading)
        case .failed(let message): .failed(message)
        // The fresh list may have what the kept one doesn't.
        case .loading: rows ?? .loading(loading)
        case .loaded: rows
        }
    }

    /// The rows there are; nil when nothing matches.
    private var rows: SuggestionContent? {
        switch (list, ranking) {
        case (let list?, _): .rows(list)
        case (nil, .under): .loading("Searching…")
        case (nil, .done), (nil, .nothing): nil
        }
    }

    // MARK: What's typed

    private var query: Query? { editor.beforeCaret.flatMap(Query.init(before:)) }

    /// The user changed the text.
    func typed() {
        guard let query else { return close() }
        switch phase {
        case .dismissed: break
        case .closed:
            fetch(query)
            show(query, .none)
        case .open(let shown, _): change(from: shown, to: query)
        }
    }

    /// The caret moved, or the text was replaced from outside.
    func moved() {
        guard phase != .closed else { return }
        guard let query else { return close() }
        switch phase {
        case .open(let shown, _) where shown != query: change(from: shown, to: query)
        case .open, .dismissed, .closed: break
        }
    }

    private func change(from shown: Query, to query: Query) {
        if !shown.sharesList(with: query) {
            stopRanking()
            fetch(query)
        }
        show(query, .none)
    }

    private func show(_ query: Query, _ choice: Choice) {
        phase = .open(query, choice)
        switch query {
        case .command(let query):
            stopRanking()
            list = commands.entries.flatMap { SuggestionList(query.matches(in: $0)) }
        case .reference(let query):
            switch ranking {
            case .nothing(let shorter) where query.text.hasPrefix(shorter.text): break
            case .nothing, .done, .under: rank(query)
            }
        }
        settle()
    }

    /// Makes the choice that was asked for before the rows were there, or drops it when there will be none.
    private func settle() {
        guard case .open(let query, .best) = phase else { return }
        switch (content, ranking) {
        case (.rows(let list)?, .done), (.rows(let list)?, .nothing): choose(list.selected)
        case (.failed?, _), (nil, _): phase = .open(query, .none)
        case (.rows?, .under), (.loading?, _): break
        }
    }

    private func rank(_ query: ReferenceQuery) {
        stopRanking()
        guard let choices = references.entries else {
            list = nil
            return
        }
        // Nothing to look for: the first ones, at once.
        guard !query.text.isEmpty else {
            list = query.matches(in: choices).flatMap(SuggestionList.init)
            return
        }
        let search = Task.detached { query.matches(in: choices) }
        let task = Task {
            let rows = await withTaskCancellationHandler {
                await search.value
            } onCancel: {
                search.cancel()
            }
            guard !Task.isCancelled, let rows else { return }
            ranked(rows, for: query)
        }
        ranking = .under(task)
    }

    private func ranked(_ rows: [Suggestion], for query: ReferenceQuery) {
        ranking = rows.isEmpty ? .nothing(query) : .done
        list = SuggestionList(rows)
        settle()
    }

    private func stopRanking() {
        if case .under(let task) = ranking { task.cancel() }
        ranking = .done
    }

    private func close() {
        guard phase != .closed else { return }
        stopRanking()
        phase = .closed
        list = nil
    }

    private func dismiss() {
        stopRanking()
        phase = .dismissed
        list = nil
    }

    private func fetch(_ query: Query) {
        loading?.cancel()
        let source = source
        switch query {
        case .command:
            commands = .loading(kept: source.keptCommands())
            loading = Task {
                let answer = await Self.answer("Commands didn't load", source.commands)
                guard !Task.isCancelled else { return }
                let kept = commands.entries
                commands = answer
                loaded(changed: kept == nil || kept != answer.entries)
            }
        case .reference:
            references = .loading(kept: references.entries)
            loading = Task {
                let answer = await Self.answer("Files and sessions didn't load", source.references)
                guard !Task.isCancelled else { return }
                let kept = references.entries
                references = answer
                loaded(changed: kept == nil || kept != answer.entries)
            }
        }
    }

    /// The open query's list came. The same one as before leaves its rows, and the selection in them.
    private func loaded(changed: Bool) {
        guard case .open(let query, let choice) = phase else { return }
        if changed {
            stopRanking()
            show(query, choice)
        } else {
            settle()
        }
    }

    private static func answer<Entries>(
        _ failure: String, _ load: @MainActor () async throws -> Entries
    ) async -> Listed<Entries> {
        do {
            return .loaded(try await load())
        } catch {
            return .failed("\(failure): \(String(describing: error))")
        }
    }

    // MARK: Choosing

    /// Puts what the row stands for in the box in place of what's typed of it: a command, ready for its arguments, or a
    /// reference's chip.
    func choose(_ row: Suggestion) {
        guard case .open(let query, _) = phase else { return }
        dismiss()
        editor.complete(last: query.typed, with: row.completion)
    }

    // MARK: Keys

    var chords: [KeyChord] {
        let closing = [KeyChord(.escape), KeyChord(.w, [.command])]
        let choosing = [KeyChord(.return), KeyChord(.tab)] + closing
        return switch content {
        case nil: []
        case .rows: [KeyChord(.up), KeyChord(.down)] + choosing
        case .loading: choosing
        case .failed: closing
        }
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        switch chord {
        case KeyChord(.escape), KeyChord(.w, [.command]): dismiss()
        case KeyChord(.up): list?.move(by: -1)
        case KeyChord(.down): list?.move(by: 1)
        default:
            guard case .open(let query, _) = phase else { return false }
            phase = .open(query, .best)
            settle()
        }
        return true
    }
}

extension PromptSuggestions.Source {
    @MainActor
    init(store: Store, place: PromptPlace) {
        self.init(
            keptCommands: { store.keptCommands(for: place) },
            commands: { try await store.commands(for: place) },
            references: { try await store.references(for: place) })
    }
}

/// Where a box's suggestions show.
enum PromptSuggestionsEdge {
    /// Right above the box, no higher than its screen's top.
    case aboveBox
    /// Over the box's own text, beside the line that's typed on, whose top and bottom in the box this gives: a box that fills
    /// the window has nothing above it.
    case inBox(line: @MainActor () -> ClosedRange<CGFloat>)
}

/// The suggestions over their box, as wide as it. `active`: the box takes input and has the keys.
struct PromptSuggestionsLayer: ViewModifier {
    let model: PromptSuggestions
    var edge = PromptSuggestionsEdge.aboveBox
    let active: Bool
    /// The room above the box on its screen (`promptArea`).
    @State private var room: CGFloat = .infinity
    @State private var height: CGFloat = .infinity
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    private var shown: SuggestionContent? { active ? model.content : nil }

    func body(content: Content) -> some View {
        let gap = theme.space.s
        content
            .overlay(alignment: .top) {
                if let shown {
                    switch edge {
                    case .aboveBox:
                        list(shown, room: room - gap * 2)
                            // Its bottom at the box's top: it grows upward from there.
                            .frame(height: 0, alignment: .bottom)
                            .offset(y: -gap)
                    case .inBox(let line):
                        let line = line()
                        let (over, under) = (line.lowerBound - gap * 2, height - line.upperBound - gap * 2)
                        // Decided by the tallest it gets, so it stays on its side as what's typed leaves fewer rows.
                        if under >= min(over, PitonSuggestions.tallest(theme)) {
                            list(shown, room: under).padding(.top, line.upperBound + gap)
                        } else {
                            list(shown, room: over)
                                .frame(height: 0, alignment: .bottom)
                                .offset(y: line.lowerBound - gap)
                        }
                    }
                }
            }
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                height = $0
            }
            .onGeometryChange(for: CGFloat.self) { box in
                box.bounds(of: .promptArea).map { -$0.minY } ?? .infinity
            } action: {
                room = $0
            }
            .onChange(of: shown != nil, initial: true) { _, shows in
                if shows {
                    actions.promptSuggestions = model
                } else if actions.promptSuggestions === model {
                    actions.promptSuggestions = nil
                }
            }
            .onDisappear { if actions.promptSuggestions === model { actions.promptSuggestions = nil } }
    }

    private func list(_ shown: SuggestionContent, room: CGFloat) -> some View {
        PitonSuggestions(
            content: shown, room: room, showsSelection: showsSelection, choose: { model.choose($0) }
        )
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Touch-only, nothing moves the selection.
    private var showsSelection: Bool {
        #if os(macOS)
            true
        #else
            switch HardwareKeyboard.shared.state {
            case .connected: true
            case .absent: false
            }
        #endif
    }
}

extension CoordinateSpaceProtocol where Self == NamedCoordinateSpace {
    /// The screen a prompt box is on.
    fileprivate static var promptArea: NamedCoordinateSpace { .named("piton.prompt-area") }
}

extension View {
    /// The screen of the prompt box in it: what the box shows above itself stays inside.
    func promptArea() -> some View { coordinateSpace(.promptArea) }
}
