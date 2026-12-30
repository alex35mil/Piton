import Observation
import PitonKit
import SwiftUI

/// Where a question shows: its session's screen, in the window or in a modal (the floating panel's).
struct QuestionPlace: Hashable {
    let session: SessionKey
    let modal: UUID?
}

/// What a key does in the question that has the keys.
enum QuestionKey: Hashable {
    /// To the next row (1) or the one before (-1), once the caret has no line to go to.
    case move(Int)
    /// To the next row (1) or the one before (-1).
    case field(Int)
    /// Into the row's list (1) or back out of it (-1); a switch's options.
    case sideways(Int)
    /// ↩: sends a form, or chooses the row.
    case submit
    /// Sends a form, from any of its fields.
    case send
    /// Ticks, flips, or opens the row.
    case toggle
    /// The answer that says no.
    case refuse
    /// The one switch, from any row.
    case flip
    case back
    case details
    /// Down (1) or up (-1).
    case scroll(Int)
    /// The answer with this number, from 1.
    case row(Int)
}

/// A question card's state: the question as far as the user got (`OpenQuestion`, kept by the store), the field with the
/// caret, and sending the answer. The card's clicks and taps and the window's keys (`ActionHandler`) both come here.
@MainActor
@Observable
final class QuestionCardModel {
    /// How the user answers: with keys, over a numbered list, or by touch, with large buttons.
    enum Layout {
        case keys, touch

        @MainActor static var current: Layout {
            #if os(macOS)
                .keys
            #else
                switch HardwareKeyboard.shared.state {
                case .connected: .keys
                case .absent: .touch
                }
            #endif
        }
    }

    /// How long a question that just appeared takes nothing: what's pressed then was meant for the one before it.
    nonisolated static let settling: Duration = .milliseconds(400)

    let place: QuestionPlace
    private(set) var open: OpenQuestion {
        didSet {
            guard open != oldValue else { return }
            store.keep(place.session, open)
            // Another step starts at its top.
            if open.step != oldValue.step { scroll.toTop() }
        }
    }
    /// An answer is on its way: nothing else is taken meanwhile.
    private(set) var isSending = false
    /// The text field with the caret.
    private(set) var field: OpenQuestion.Row.ID?
    /// The keys' last scroll.
    private(set) var scroll = KeyScroll()
    /// Whether there's more than the card shows.
    var overflows = false
    @ObservationIgnored private let store: Store
    @ObservationIgnored private weak var actions: ActionHandler?
    @ObservationIgnored private let now: () -> ContinuousClock.Instant
    @ObservationIgnored private var appeared: ContinuousClock.Instant
    @ObservationIgnored private let readLayout: () -> Layout
    /// Whether the prompt box under it holds nothing: then a question that appears takes the keys.
    @ObservationIgnored private let boxIsEmpty: () -> Bool
    /// A keyboard may come or go while it shows.
    var layout: Layout { readLayout() }

    init(
        _ question: Question, at place: QuestionPlace, store: Store, actions: ActionHandler,
        boxIsEmpty: @escaping () -> Bool, layout: @escaping () -> Layout = { .current },
        now: @escaping () -> ContinuousClock.Instant = { .now }
    ) {
        self.place = place
        self.store = store
        self.actions = actions
        readLayout = layout
        self.boxIsEmpty = boxIsEmpty
        self.now = now
        open = store.openQuestion(place.session, question)
        appeared = now()
    }

    var hasKeys: Bool { actions?.answering === self }

    /// The card is on screen. It takes the keys, unless the user is writing something in the prompt box.
    func appear() {
        appeared = now()
        store.keep(place.session, open)
        actions?.register(question: self)
        if boxIsEmpty(), !TextEditing.isComposing {
            switch layout {
            case .keys: actions?.giveKeys(toQuestionAt: place)
            case .touch: break
            }
        }
        placeCaret()
    }

    func disappear() { actions?.unregister(question: self) }

    /// The question as it shows now.
    func update(_ question: Question) {
        if !open.refresh(question) {
            appeared = now()
            isSending = false
            placeCaret()
        }
    }

    /// The keys came or went.
    func keysMoved() { placeCaret() }

    // MARK: Answering

    /// A click or a tap on a row.
    func press(_ id: OpenQuestion.Row.ID) {
        takeKeys()
        change { $0.choose(id) }
    }

    func pick(_ option: String, in id: OpenQuestion.Row.ID) {
        takeKeys()
        change {
            $0.highlight(id)
            $0.pick(option, in: id)
            return .stays
        }
    }

    func toggle(_ detail: Question.Detail) { open.toggle(detail) }

    /// ⌘C on the page's row, which has nothing else to copy.
    func copyLink() -> Bool {
        guard open.highlighted == .link, let link = open.question.link else { return false }
        Pasteboard.copy(link)
        return true
    }

    func back() {
        if open.back() { placeCaret() }
    }

    func text(_ id: OpenQuestion.Row.ID) -> Binding<String> {
        Binding(get: { [self] in open.text(id) }, set: { [self] in open.setText(id, $0) })
    }

    /// The caret in a row's field: put there by the model, or by a click.
    func caret(in id: OpenQuestion.Row.ID) -> Binding<Bool> {
        Binding(
            get: { [self] in field == id },
            set: { [self] focused in
                if focused {
                    field = id
                    open.highlight(id)
                    takeKeys()
                } else if field == id, !hasKeys {
                    field = nil
                }
            })
    }

    /// ⇥ in one of its fields on an iPad, which sees it before the window's shortcuts.
    func pressTab(_ chord: KeyChord) -> Bool {
        switch actions?.press(chord) {
        case .run?, .pending?, .cancelled?, .off?: true
        case .passThrough?, nil: false
        }
    }

    private func takeKeys() {
        switch layout {
        case .keys: actions?.answer(at: place)
        case .touch: break
        }
    }

    /// Whether it takes anything now.
    private var isSettled: Bool { !isSending && now() - appeared >= Self.settling }

    private func change(_ body: (inout OpenQuestion) -> OpenQuestion.Outcome) {
        guard isSettled else { return }
        let step = open.step
        let outcome = body(&open)
        placeCaret(opened: open.step != step)
        switch outcome {
        case .stays: break
        case .answer(let answer): send(answer)
        case .open(let link): Browser.open(link)
        case .showChange: showChange()
        }
    }

    /// The caret follows the keys' row. By touch it goes to a field only when its step just opened to be typed in.
    private func placeCaret(opened: Bool = false) {
        if hasKeys {
            field = open.isTyping ? open.highlighted : nil
            return
        }
        switch open.step {
        case .deny?, .own?: if opened, layout == .touch { field = open.highlighted }
        case nil, .options?, .always?: field = nil
        }
    }

    private func send(_ answer: QuestionAnswer) {
        isSending = true
        let question = open.question
        Task {
            do {
                if let actions {
                    try await actions.answer(question, with: answer, in: place.session)
                } else {
                    try await store.answer(place.session, question: question.id, with: answer)
                }
            } catch {
                isSending = false
                actions?.reportFailure("Answer wasn't sent", error)
            }
        }
    }

    private func showChange() {
        let id = open.question.id
        actions?.run("Diff didn't open") { [weak self] in
            guard let self else { return }
            let files = try await store.fileReview(place.session, question: id)
            actions?.inspect(.changes(files), of: place.session)
        }
    }

    // MARK: Keys

    func canPress(_ key: QuestionKey) -> Bool {
        switch key {
        case .move(let count):
            guard let row = open.highlightedRow, open.isTyping else { return true }
            return open.stops.count > 1 && TextEditing.caretLeaves(open.text(row.id), down: count > 0)
        case .sideways(let count): return open.canGoSideways(count)
        case .toggle: return open.canToggle
        case .send: return open.sendRow != nil
        case .refuse: return open.refusalRow != nil
        case .flip: return open.switchRow != nil
        case .details: return open.hasFolds
        case .scroll: return overflows
        case .field, .submit, .back: return true
        case .row(let number): return number <= open.numbered.count
        }
    }

    func press(_ key: QuestionKey) {
        switch key {
        case .move(let count), .field(let count):
            change {
                $0.move(by: count)
                return .stays
            }
        case .sideways(let count): change { $0.goSideways(count) }
        case .submit: change { $0.submit() }
        case .send: change { $0.send() }
        case .toggle: change { $0.toggleRow() }
        case .refuse: change { $0.refuse() }
        case .flip:
            change {
                $0.flipSwitch()
                return .stays
            }
        case .back: back()
        case .details: open.toggleDetails()
        case .scroll(let direction): scroll.scroll(direction)
        case .row(let number):
            let answers = open.numbered
            guard answers.indices.contains(number - 1) else { return }
            change { $0.choose(answers[number - 1].id) }
        }
    }
}
