import PitonKit
import SwiftUI

/// What a prompt box offers for what's typed before the caret: the commands, after a `/` that starts the message
/// (`CommandQuery`), and the files, after an `@` that starts a word (`FileQuery`). It opens as that's typed, never for moving the
/// caret there, and closes when the caret leaves it, a row is chosen, or Esc is pressed, which holds until another one is
/// started. While it shows, it has ↑, ↓, ↩, ⇥, and Esc before the text and the keymap (`ActionHandler.promptSuggestions`); every
/// other key is the text's.
@MainActor @Observable
final class PromptSuggestions: OverlayKeys {
    /// What's typed that it completes.
    private enum Query: Equatable {
        case command(CommandQuery)
        case file(FileQuery)

        init?(before text: String) {
            if let command = CommandQuery(before: text) {
                self = .command(command)
            } else if let file = FileQuery(before: text) {
                self = .file(file)
            } else {
                return nil
            }
        }

        /// The end of the text before the caret that a chosen row takes the place of.
        var typed: String {
            switch self {
            case .command(let query): "/" + query.name
            case .file(let query): "@" + query.text
            }
        }
    }

    private enum Phase: Equatable {
        case closed
        /// Esc, or a row chosen: closed while the same command or file is typed on.
        case dismissed
        case open(Query)
    }

    /// Where a box's lists come from.
    struct Source {
        let commands: @MainActor () async throws -> [PromptCommand]
        let files: @MainActor () async throws -> [String]
    }

    /// What the host last listed: shown while a fresh list loads.
    private enum Listed<Entry: Equatable>: Equatable {
        case none
        case loaded([Entry])
        case failed(String)
    }

    /// The files that match what's typed: found off the main actor, a moment after it's typed.
    private enum Ranking {
        /// The rows are the open query's.
        case done
        /// No file matches this, nor will one match more of it.
        case nothing(FileQuery)
        /// The rows are still an earlier query's; `choosing`: the best one is chosen once they aren't (↩ or ⇥ came first).
        case under(Task<Void, Never>, choosing: Bool)
    }

    private var phase = Phase.closed
    private var commands = Listed<PromptCommand>.none
    private var files = Listed<String>.none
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
        files = .none
        list = nil
        switch phase {
        case .open(let query): fetch(query)
        case .closed, .dismissed: break
        }
    }

    /// What it shows; nil when it's closed or nothing matches.
    var content: SuggestionContent? {
        guard case .open(let query) = phase else { return nil }
        return switch query {
        case .command: content(commands, loading: "Loading commands…")
        case .file: content(files, loading: "Loading files…")
        }
    }

    private func content<Entry>(_ listed: Listed<Entry>, loading: String) -> SuggestionContent? {
        switch listed {
        case .none: .loading(loading)
        case .failed(let message): .failed(message)
        case .loaded:
            switch (list, ranking) {
            case (let list?, _): .rows(list)
            case (nil, .under): .loading("Searching files…")
            case (nil, .done), (nil, .nothing): nil
            }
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
            show(query)
            fetch(query)
        case .open: show(query)
        }
    }

    /// The caret moved, or the text was replaced from outside.
    func moved() {
        guard phase != .closed else { return }
        guard let query else { return close() }
        switch phase {
        case .open(let shown) where shown != query: show(query)
        case .open, .dismissed, .closed: break
        }
    }

    private func show(_ query: Query) {
        phase = .open(query)
        switch query {
        case .command(let query):
            stopRanking()
            list =
                switch commands {
                case .loaded(let commands): SuggestionList(query.matches(in: commands))
                case .none, .failed: nil
                }
        case .file(let query):
            switch ranking {
            case .nothing(let shorter) where query.text.hasPrefix(shorter.text): break
            case .nothing, .done, .under: rank(query)
            }
        }
    }

    private func rank(_ query: FileQuery) {
        stopRanking()
        guard case .loaded(let files) = files else {
            list = nil
            return
        }
        // Nothing to look for: the first ones, at once.
        guard !query.text.isEmpty else {
            list = query.matches(in: files).flatMap(SuggestionList.init)
            return
        }
        let search = Task.detached { query.matches(in: files) }
        let task = Task {
            let rows = await withTaskCancellationHandler {
                await search.value
            } onCancel: {
                search.cancel()
            }
            guard !Task.isCancelled, let rows else { return }
            ranked(rows, for: query)
        }
        ranking = .under(task, choosing: false)
    }

    private func ranked(_ rows: [Suggestion], for query: FileQuery) {
        let chosen =
            switch ranking {
            case .under(_, let choosing): choosing
            case .done, .nothing: false
            }
        ranking = rows.isEmpty ? .nothing(query) : .done
        list = SuggestionList(rows)
        if chosen, let list { choose(list.selected) }
    }

    private func stopRanking() {
        if case .under(let task, _) = ranking { task.cancel() }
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
        loading = Task {
            switch query {
            case .command:
                let answer = await Self.answer("Commands didn't load", source.commands)
                guard !Task.isCancelled, answer != commands else { return }
                commands = answer
            case .file:
                let answer = await Self.answer("Files didn't load", source.files)
                guard !Task.isCancelled, answer != files else { return }
                files = answer
                stopRanking()
            }
            if case .open(let query) = phase { show(query) }
        }
    }

    private static func answer<Entry>(
        _ failure: String, _ load: @MainActor () async throws -> [Entry]
    ) async -> Listed<Entry> {
        do {
            return .loaded(try await load())
        } catch {
            return .failed("\(failure): \(String(describing: error))")
        }
    }

    // MARK: Choosing

    /// Puts what the row stands for in the box in place of what's typed of it: a command, ready for its arguments, or a file's
    /// chip.
    func choose(_ row: Suggestion) {
        guard case .open(let query) = phase else { return }
        dismiss()
        let chosen: MessageText =
            switch query {
            case .command: MessageText(row.title)
            case .file: MessageText([.reference(.file(path: row.id))])
            }
        editor.complete(last: query.typed, with: chosen)
    }

    // MARK: Keys

    var chords: [KeyChord] {
        let choosing = [KeyChord(.up), KeyChord(.down), KeyChord(.tab), KeyChord(.escape)]
        switch (content, ranking) {
        case (nil, _): return []
        case (_, .under): return choosing + [KeyChord(.return)]
        case (.rows(let list)?, .done), (.rows(let list)?, .nothing):
            return choosing + (isWhole(list.selected) ? [] : [KeyChord(.return)])
        case (.loading?, .done), (.failed?, .done), (.loading?, .nothing), (.failed?, .nothing):
            return [KeyChord(.escape)]
        }
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        switch chord {
        case KeyChord(.escape): dismiss()
        case KeyChord(.up): list?.move(by: -1)
        case KeyChord(.down): list?.move(by: 1)
        default:
            switch ranking {
            case .under(let task, _): ranking = .under(task, choosing: true)
            case .done, .nothing: if let list { choose(list.selected) }
            }
        }
        return true
    }

    /// A command whose whole name is typed: there's nothing to complete, and ↩ sends the message.
    private func isWhole(_ row: Suggestion) -> Bool {
        guard case .open(.command(let query)) = phase else { return false }
        return row.title == "/" + query.name
    }
}

extension PromptSuggestions.Source {
    @MainActor
    init(store: Store, place: PromptPlace) {
        self.init(
            commands: { try await store.commands(for: place) },
            files: {
                switch try await store.files(for: place) {
                case .files(let listed): listed.files
                case .noCheckout: []
                }
            })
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
