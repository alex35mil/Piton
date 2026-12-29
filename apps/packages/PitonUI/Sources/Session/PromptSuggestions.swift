import PitonKit
import SwiftUI

/// What a prompt box offers for what's typed before the caret: the commands, after a `/` that starts the message
/// (`CommandQuery`). It opens as that's typed, never for moving the caret there, and closes when the caret leaves it, a row is
/// chosen, or Esc is pressed, which holds until another one is started. While it shows, it has ↑, ↓, ↩, ⇥, and Esc before the
/// text and the keymap (`ActionHandler.promptSuggestions`); every other key is the text's.
@MainActor @Observable
final class PromptSuggestions: OverlayKeys {
    private enum Phase: Equatable {
        case closed
        /// Esc, or a row chosen: closed while the same command is typed on.
        case dismissed
        case open(CommandQuery)
    }

    private enum Commands: Equatable {
        case none
        case loaded([PromptCommand])
        case failed(String)
    }

    private var phase = Phase.closed
    /// What the host last listed: shown while a fresh list loads.
    private var commands = Commands.none
    /// The rows for the open query, with the selection the keys move.
    private var list: SuggestionList?
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private let editor: PromptEditor
    @ObservationIgnored private var load: @MainActor () async throws -> [PromptCommand]

    init(editor: PromptEditor, load: @escaping @MainActor () async throws -> [PromptCommand]) {
        self.editor = editor
        self.load = load
    }

    /// The box is another session's, or one that runs elsewhere: what was listed isn't its own.
    func list(with load: @escaping @MainActor () async throws -> [PromptCommand]) {
        self.load = load
        loading?.cancel()
        commands = .none
        list = nil
        switch phase {
        case .open: fetch()
        case .closed, .dismissed: break
        }
    }

    /// What it shows; nil when it's closed or nothing matches.
    var content: SuggestionContent? {
        guard case .open = phase else { return nil }
        return switch commands {
        case .none: .loading("Loading commands…")
        case .failed(let message): .failed(message)
        case .loaded: list.map(SuggestionContent.rows)
        }
    }

    // MARK: What's typed

    /// The user changed the text.
    func typed() {
        guard let query = editor.beforeCaret.flatMap(CommandQuery.init(before:)) else { return close() }
        switch phase {
        case .dismissed: break
        case .closed:
            show(query)
            fetch()
        case .open: show(query)
        }
    }

    /// The caret moved, or the text was replaced from outside.
    func moved() {
        guard phase != .closed else { return }
        guard let query = editor.beforeCaret.flatMap(CommandQuery.init(before:)) else { return close() }
        switch phase {
        case .open(let shown) where shown != query: show(query)
        case .open, .dismissed, .closed: break
        }
    }

    private func show(_ query: CommandQuery) {
        phase = .open(query)
        list = matches(query)
    }

    private func matches(_ query: CommandQuery) -> SuggestionList? {
        switch commands {
        case .loaded(let commands): SuggestionList(query.matches(in: commands))
        case .none, .failed: nil
        }
    }

    private func close() {
        guard phase != .closed else { return }
        phase = .closed
        list = nil
    }

    private func dismiss() {
        phase = .dismissed
        list = nil
    }

    private func fetch() {
        loading?.cancel()
        let load = load
        loading = Task {
            let answer: Commands
            do {
                answer = .loaded(try await load())
            } catch {
                answer = .failed("Commands didn't load: \(String(describing: error))")
            }
            guard !Task.isCancelled, answer != commands else { return }
            commands = answer
            if case .open(let query) = phase { list = matches(query) }
        }
    }

    // MARK: Choosing

    /// Puts the command in the box in place of what's typed of it, ready for its arguments.
    func choose(_ row: Suggestion) {
        guard case .open(let query) = phase else { return }
        dismiss()
        editor.complete(last: "/" + query.name, with: row.title)
    }

    // MARK: Keys

    var chords: [KeyChord] {
        switch content {
        case .rows(let list):
            [KeyChord(.up), KeyChord(.down), KeyChord(.tab), KeyChord(.escape)]
                + (isWhole(list.selected) ? [] : [KeyChord(.return)])
        case .loading, .failed: [KeyChord(.escape)]
        case nil: []
        }
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        switch chord {
        case KeyChord(.escape): dismiss()
        case KeyChord(.up): list?.move(by: -1)
        case KeyChord(.down): list?.move(by: 1)
        default: if let list { choose(list.selected) }
        }
        return true
    }

    /// Its whole name is typed: there's nothing to complete, and ↩ sends the message.
    private func isWhole(_ row: Suggestion) -> Bool {
        guard case .open(let query) = phase else { return false }
        return row.title == "/" + query.name
    }
}

/// The suggestions over their box: right above it, as wide as it, no higher than its screen's top. `active`: the box takes input
/// and has the keys.
struct PromptSuggestionsLayer: ViewModifier {
    let model: PromptSuggestions
    let active: Bool
    /// The room above the box on its screen (`promptArea`).
    @State private var room: CGFloat = .infinity
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    private var shown: SuggestionContent? { active ? model.content : nil }

    func body(content: Content) -> some View {
        let gap = theme.space.s
        content
            .overlay(alignment: .top) {
                if let shown {
                    PitonSuggestions(
                        content: shown, room: room - gap * 2, showsSelection: showsSelection,
                        choose: { model.choose($0) }
                    )
                    .fixedSize(horizontal: false, vertical: true)
                    // Its bottom at the box's top: it grows upward from there.
                    .frame(height: 0, alignment: .bottom)
                    .offset(y: -gap)
                }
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
