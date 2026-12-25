import Foundation

/// A question as the user answers it: what's filled in (`QuestionForm`), the step open inside it, and the row the keys
/// are on. It says what a card shows as rows, and what choosing one comes to, the same for touch and for keys.
///
/// ```text
///   the question ──a choice──▶ its options ──Something else…──▶ an answer of the user's own
///        │  ├─────Always allow…──▶ what it saves
///        │  └─────Deny…──▶ why not
///        ◀──────── back, or chosen
/// ```
public struct OpenQuestion: Sendable, Hashable {
    /// One choice: a choice field's, or one row's of a settings field.
    public struct Slot: Sendable, Hashable {
        public let field: String
        public let setting: String?

        public init(_ field: String, setting: String? = nil) {
            self.field = field
            self.setting = setting
        }
    }

    /// A step inside the question, in place of what it asks.
    public enum Step: Sendable, Hashable {
        /// A choice's options.
        case options(Slot)
        /// An answer of the user's own, typed.
        case own(Slot)
        /// What "always" saves, and where.
        case always
        /// Why not: for the agent, or nothing, which stops the run.
        case deny
    }

    /// What choosing a row comes to, past this question's own state.
    public enum Outcome: Sendable, Hashable {
        case stays
        /// The text being typed takes a line break.
        case newline
        case answer(QuestionAnswer)
        case open(String)
        case copy(String)
        /// The change's whole diff.
        case showChange
    }

    /// Something the user can choose or fill in.
    public struct Row: Sendable, Hashable, Identifiable {
        public enum ID: Sendable, Hashable {
            case field(String)
            case setting(Slot)
            case option(Slot, String)
            /// Opens the step where the user types an answer of their own.
            case own(Slot)
            case ownText(Slot)
            case reason
            case answer(QuestionAnswer.Kind)
            case link
            case copyLink
            case change
            /// What ends a step.
            case useOwn(Slot)
            case save
            case tellAgent
            case stopRun
        }

        public enum Control: Sendable, Hashable {
            /// It does something, or opens a step.
            case action
            /// A few short options side by side.
            case options([Question.Option], chosen: String)
            /// A choice's value, whose options open in a step; nil until the user chooses.
            case value(String?)
            case check(Bool)
            /// One of a choice's options.
            case option(chosen: Bool, recommended: Bool)
            case text(Question.TextInput)
        }

        /// What an answer is to the others.
        public enum Weight: Sendable, Hashable {
            /// The first one.
            case primary(losesWork: Bool)
            /// The one that says no.
            case refusal
            case other
        }

        public enum Place: Sendable, Hashable {
            /// With what the question says: it scrolls.
            case content
            /// Under it, in place.
            case answers(Weight)
        }

        public let id: ID
        /// Empty when the question's title says it.
        public let label: String
        public var description: String?
        /// Over the first row of a list.
        public var heading: String?
        public let control: Control
        public var place = Place.content
    }

    private struct Opened: Sendable, Hashable {
        let step: Step
        /// The row it opened from: where the keys go back to.
        let from: Row.ID
    }

    public private(set) var form: QuestionForm
    private var opened: [Opened] = []
    /// The row the keys are on; nil: none.
    public private(set) var highlighted: Row.ID?
    /// Why not, as typed so far.
    private var reason = ""
    /// Answers of the user's own, as typed so far.
    private var ownTexts: [Slot: String] = [:]
    /// The folded lists the user opened.
    private var unfolded: Set<Question.Detail> = []

    public init(_ question: Question) {
        form = QuestionForm(question)
        highlighted = home
    }

    public var question: Question { form.question }
    /// The step open; nil for the question itself.
    public var step: Step? { opened.last?.step }

    /// The question as it shows now, everything the user did kept; from the start, and false, when it asks something else.
    @discardableResult
    public mutating func refresh(_ question: Question) -> Bool {
        if form.refresh(question) { return true }
        self = OpenQuestion(question)
        return false
    }

    // MARK: What it shows

    public var title: String {
        switch step {
        case nil: form.title
        case .options(let slot)?, .own(let slot)?: choice(slot)?.label.nonEmpty ?? form.title
        case .always?: offered(.always)?.label ?? form.title
        case .deny?: "Why not?"
        }
    }

    public var rows: [Row] {
        switch step {
        case nil: questionRows
        case .options(let slot)?: choice(slot).map { optionRows($0.choice, slot) } ?? []
        case .own(let slot)?:
            [
                Row(
                    id: .ownText(slot), label: "",
                    control: .text(.init(value: "", placeholder: "Your answer", multiline: false, required: true))),
                Row(
                    id: .useOwn(slot), label: directChoice == nil ? "Use this" : "Send", control: .action,
                    place: .answers(.primary(losesWork: false))),
            ]
        case .always?:
            fieldRows(form.visible(alwaysFields)) + [
                Row(
                    id: .save, label: "Save and allow", control: .action,
                    place: .answers(.primary(losesWork: false)))
            ]
        case .deny?:
            [
                Row(
                    id: .reason, label: "",
                    control: .text(
                        .init(value: "", placeholder: "A reason, for the agent", multiline: false, required: false))),
                Row(
                    id: .tellAgent, label: "Tell the agent, and let it go on", control: .action,
                    place: .answers(.primary(losesWork: false))),
                Row(
                    id: .stopRun, label: "Stop the run", description: "No reason given", control: .action,
                    place: .answers(.other)),
            ]
        }
    }

    /// What it saves, as filled in: with the Always allow step.
    public var saves: (file: String, entry: String)? {
        switch step {
        case .always?: form.saves(alwaysFields)
        case nil, .options?, .own?, .deny?: nil
        }
    }

    /// Whether a list shows its lines: always for what a yes approves.
    public func isUnfolded(_ detail: Question.Detail) -> Bool {
        switch detail.role {
        case .approved: true
        case .context: unfolded.contains(detail)
        }
    }

    public var highlightedRow: Row? { highlighted.flatMap(row) }

    /// Whether the keys are in a text field.
    public var isTyping: Bool {
        switch highlightedRow?.control {
        case .text?: true
        case .action?, .options?, .value?, .check?, .option?, nil: false
        }
    }

    private func row(_ id: Row.ID) -> Row? { rows.first { $0.id == id } }

    private var questionRows: [Row] {
        let content: [Row]
        if let direct = directChoice {
            content = optionRows(direct.choice, direct.slot)
        } else {
            content = fieldRows(form.visible(question.fields))
        }
        return content + answerRows
    }

    /// The question's own answers: the first, the one that says no, the rest, then what only looks.
    private var answerRows: [Row] {
        var answers = question.answers.filter { directChoice == nil || $0.id != .send }.map(answerRow)
        if question.link != nil {
            // Opening the page is what it asks first; what's typed comes back from there.
            answers = answers.map { row in
                var row = row
                if case .answers(.primary) = row.place { row.place = .answers(.other) }
                return row
            }
            answers.insert(
                Row(id: .link, label: "Open page", control: .action, place: .answers(.primary(losesWork: false))),
                at: 0)
        }
        if let refusal = answers.firstIndex(where: { $0.place == .answers(.refusal) }), refusal > 1 {
            answers.insert(answers.remove(at: refusal), at: 1)
        }
        if question.link != nil {
            answers.append(Row(id: .copyLink, label: "Copy link", control: .action, place: .answers(.other)))
        }
        if case .changes(let files)? = question.subject {
            let label = files.count == 1 ? "Open full diff" : "Open full diffs"
            answers.append(Row(id: .change, label: label, control: .action, place: .answers(.other)))
        }
        return answers
    }

    private func answerRow(_ offered: Question.Offered) -> Row {
        let isFirst = offered.id == question.answers.first?.id
        let weight: Row.Weight
        var label = offered.label
        switch offered.offer {
        case .once(let losesWork): weight = isFirst || losesWork ? .primary(losesWork: losesWork) : .other
        case .untilSettled, .session, .yes, .send: weight = isFirst ? .primary(losesWork: false) : .other
        case .always(let fields):
            weight = isFirst ? .primary(losesWork: false) : .other
            if !fields.isEmpty { label += "…" }
        case .deny(let takesReason):
            weight = .refusal
            if takesReason { label += "…" }
        case .no: weight = .refusal
        // A confirm has a no of its own.
        case .dismiss: weight = question.answers.contains { $0.id == .no } ? .other : .refusal
        }
        return Row(id: .answer(offered.id), label: label, control: .action, place: .answers(weight))
    }

    private func optionRows(_ choice: Question.Choice, _ slot: Slot) -> [Row] {
        let picked = picked(slot)
        var rows = choice.options.map { option in
            Row(
                id: .option(slot, option.id), label: option.label, description: option.description,
                control: .option(chosen: picked == .option(option.id), recommended: option.recommended))
        }
        if choice.own { rows.append(Row(id: .own(slot), label: "Something else…", control: .action)) }
        return rows
    }

    private func fieldRows(_ fields: [Question.Field]) -> [Row] {
        fields.flatMap { field -> [Row] in
            switch field.input {
            case .choice(let choice):
                let picked = form.picked(field.id)
                let label = field.label.nonEmpty ?? "Your choice"
                if case .option(let chosen)? = picked, choice.isShort {
                    return [Row(id: .field(field.id), label: label, control: .options(choice.options, chosen: chosen))]
                }
                return [Row(id: .field(field.id), label: label, control: .value(choice.label(of: picked)))]
            case .choices(let options, _):
                let chosen = form.chosen(field.id)
                return options.enumerated().map { index, option in
                    Row(
                        id: .option(Slot(field.id), option.id), label: option.label, description: option.description,
                        heading: index == 0 ? field.label.nonEmpty : nil,
                        control: .check(chosen.contains(option.id)))
                }
            case .text(let text):
                return [Row(id: .field(field.id), label: field.label, control: .text(text))]
            case .settings(let settings):
                let values = form.settings(field.id)
                return settings.enumerated().map { index, setting in
                    Row(
                        id: .setting(Slot(field.id, setting: setting.id)), label: setting.label,
                        description: setting.description, heading: index == 0 ? field.label.nonEmpty : nil,
                        control: .value(setting.choice.label(of: values[setting.id])))
                }
            }
        }
    }

    // MARK: Moving

    /// Where the keys start on what shows now. None on anything that could approve: ↩ alone never does.
    private var home: Row.ID? {
        switch step {
        case .options(let slot)?:
            if case .option(let id)? = picked(slot) { return .option(slot, id) }
            return rows.first?.id
        case .own?, .always?, .deny?: return rows.first?.id
        case nil: break
        }
        switch question.questionClass {
        case .approval, .notice: return nil
        case .input: break
        }
        if question.link != nil { return .link }
        if let direct = directChoice {
            return direct.choice.options.first(where: \.recommended).map { .option(direct.slot, $0.id) }
        }
        guard question.answers.contains(where: { $0.id == .send }) else { return nil }
        if let only = onlyText { return only }
        return form.missing(in: question.fields).map(rowID) ?? .answer(.send)
    }

    /// The keys' next row (`count` 1) or the one before (-1), around the ends.
    public mutating func move(by count: Int) {
        let ids = rows.map(\.id)
        guard !ids.isEmpty else { return }
        guard let now = highlighted.flatMap(ids.firstIndex(of:)) else {
            highlighted = count > 0 ? ids.first : ids.last
            return
        }
        highlighted = ids[(now + count + ids.count) % ids.count]
    }

    public mutating func highlight(_ id: Row.ID) {
        if row(id) != nil { highlighted = id }
    }

    /// Back a step; false on the question itself.
    public mutating func back() -> Bool {
        guard let last = opened.popLast() else { return false }
        highlighted = last.from
        return true
    }

    private mutating func open(_ step: Step, from: Row.ID) {
        opened.append(Opened(step: step, from: from))
        highlighted = home
    }

    /// The row whose switch → and ← change: the one the keys are on, or the only one there is.
    private var switchRow: Row? {
        func isSwitch(_ row: Row) -> Bool {
            switch row.control {
            case .options: true
            case .action, .value, .check, .option, .text: false
            }
        }
        if let row = highlightedRow, isSwitch(row) { return row }
        let switches = rows.filter(isSwitch)
        return switches.count == 1 ? switches.first : nil
    }

    public var hasSwitch: Bool { switchRow != nil }

    /// Changes the switch to the option after (`count` 1) or before (-1) the chosen one, stopping at the ends.
    public mutating func changeSwitch(by count: Int) {
        guard let row = switchRow, case .options(let options, let chosen) = row.control,
            let now = options.firstIndex(where: { $0.id == chosen })
        else { return }
        pick(options[min(max(now + count, 0), options.count - 1)].id, in: row.id)
    }

    /// Whether it has a list to unfold.
    public var hasFolds: Bool { step == nil && form.details.contains { $0.role == .context } }

    /// Unfolds every list, or folds them all when none is folded.
    public mutating func toggleDetails() {
        let folds = form.details.filter { $0.role == .context }
        unfolded = folds.allSatisfy(unfolded.contains) ? [] : Set(folds)
    }

    public mutating func toggle(_ detail: Question.Detail) {
        if unfolded.remove(detail) == nil { unfolded.insert(detail) }
    }

    // MARK: Filling in

    public func text(_ id: Row.ID) -> String {
        switch id {
        case .field(let field): form.text(field)
        case .ownText(let slot): ownTexts[slot] ?? ""
        case .reason: reason
        case .setting, .option, .own, .answer, .link, .copyLink, .change, .useOwn, .save, .tellAgent, .stopRun: ""
        }
    }

    public mutating func setText(_ id: Row.ID, _ text: String) {
        switch id {
        case .field(let field): form.set(field, .text(text))
        case .ownText(let slot): ownTexts[slot] = text
        case .reason: reason = text
        case .setting, .option, .own, .answer, .link, .copyLink, .change, .useOwn, .save, .tellAgent, .stopRun: break
        }
    }

    /// Picks `option` in the switch `id`.
    public mutating func pick(_ option: String, in id: Row.ID) {
        if case .field(let field) = id { form.set(field, .picked(.option(option))) }
    }

    /// Chooses a row, as ↩, a click, or a tap does.
    public mutating func choose(_ id: Row.ID) -> Outcome {
        guard let row = row(id) else { return .stays }
        highlighted = id
        switch id {
        case .field(let field):
            switch row.control {
            case .options(let options, let chosen):
                let now = options.firstIndex { $0.id == chosen } ?? 0
                pick(options[(now + 1) % options.count].id, in: id)
            case .value: open(.options(Slot(field)), from: id)
            case .text(let text):
                if text.multiline { return .newline }
                if step == nil, onlyText == id { return give(.send) }
                move(by: 1)
            case .action, .check, .option: break
            }
        case .setting(let slot): open(.options(slot), from: id)
        case .option(let slot, let option): return choose(option: option, in: slot, control: row.control)
        case .own(let slot):
            if case .own(let text)? = picked(slot), ownTexts[slot] == nil { ownTexts[slot] = text }
            open(.own(slot), from: id)
        case .ownText(let slot), .useOwn(let slot): return useOwn(slot)
        case .reason: return reason.isBlankText ? deny(reason: "") : deny(reason: reason)
        case .tellAgent:
            guard !reason.isBlankText else {
                highlighted = .reason
                return .stays
            }
            return deny(reason: reason)
        case .stopRun: return deny(reason: "")
        case .answer(let kind): return give(kind)
        case .save: return give(.always)
        case .link: return question.link.map(Outcome.open) ?? .stays
        case .copyLink: return question.link.map(Outcome.copy) ?? .stays
        case .change: return .showChange
        }
        return .stays
    }

    /// What ⌘↩ does: sends a form, or ends a step that says what it does. Never an approval's own answer.
    public mutating func accept() -> Outcome {
        switch step {
        case .always?: return give(.always)
        case .deny?: return choose(.tellAgent)
        case .own(let slot)?: return useOwn(slot)
        case .options?: return .stays
        case nil: return canAccept ? give(.send) : .stays
        }
    }

    public var canAccept: Bool {
        switch step {
        case .always?, .deny?, .own?: true
        case .options?: false
        case nil:
            question.questionClass == .input && directChoice == nil && question.answers.contains { $0.id == .send }
        }
    }

    private mutating func choose(option: String, in slot: Slot, control: Row.Control) -> Outcome {
        if case .check(let on) = control {
            let chosen = form.chosen(slot.field)
            let now = on ? chosen.filter { $0 != option } : chosen + [option]
            // In the question's order.
            form.set(slot.field, .chosen(checkOptions(slot.field).filter(now.contains)))
            return .stays
        }
        set(slot, .option(option))
        return picked()
    }

    private mutating func useOwn(_ slot: Slot) -> Outcome {
        let text = text(.ownText(slot)).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else {
            highlighted = .ownText(slot)
            return .stays
        }
        set(slot, .own(text))
        return picked()
    }

    /// After a choice was made: the question's own answers it, any other goes back to the question.
    private mutating func picked() -> Outcome {
        if directChoice != nil { return give(.send) }
        if let first = opened.first {
            opened = []
            highlighted = first.from
        }
        return .stays
    }

    /// Gives the answer `kind`: at once, or through its step. What's missing is highlighted instead.
    private mutating func give(_ kind: QuestionAnswer.Kind) -> Outcome {
        guard let offered = offered(kind) else { return .stays }
        var own: [Question.Field] = []
        switch offered.offer {
        case .deny(reason: true):
            open(.deny, from: .answer(kind))
            return .stays
        case .always(let fields) where step == nil && !fields.isEmpty:
            open(.always, from: .answer(kind))
            return .stays
        case .always(let fields): own = fields
        case .deny(reason: false), .once, .untilSettled, .session, .yes, .no, .send, .dismiss: break
        }
        if let answer = form.answer(offered) { return .answer(answer) }
        if let missing = form.missing(in: question.fields) {
            opened = []
            highlighted = rowID(missing)
        } else if let missing = form.missing(in: own) {
            highlighted = rowID(missing)
        }
        return .stays
    }

    private func deny(reason: String) -> Outcome {
        guard let offered = offered(.deny), let answer = form.answer(offered, reason: reason) else { return .stays }
        return .answer(answer)
    }

    // MARK: Lookup

    private func offered(_ kind: QuestionAnswer.Kind) -> Question.Offered? {
        question.answers.first { $0.id == kind }
    }

    private var alwaysFields: [Question.Field] {
        if case .always(let fields)? = offered(.always)?.offer { fields } else { [] }
    }

    /// The one choice the question is, when choosing answers it: nothing else to fill in, nothing chosen yet, and no
    /// option that shows something more to read first.
    private var directChoice: (slot: Slot, choice: Question.Choice)? {
        guard question.fields.count == 1, let field = question.fields.first, case .choice(let choice) = field.input,
            choice.chosen == nil, choice.options.allSatisfy({ $0.reveals == Question.Reveals() }),
            offered(.send) != nil
        else { return nil }
        return (Slot(field.id), choice)
    }

    /// The one field the question is, when it's a text.
    private var onlyText: Row.ID? {
        guard question.fields.count == 1, let field = question.fields.first, case .text = field.input else {
            return nil
        }
        return .field(field.id)
    }

    /// The row a missing value is filled in at.
    private func rowID(_ missing: QuestionForm.Missing) -> Row.ID {
        if let setting = missing.setting { return .setting(Slot(missing.field, setting: setting)) }
        return .field(missing.field)
    }

    private var allFields: [Question.Field] { form.visible(question.fields) + form.visible(alwaysFields) }

    private func checkOptions(_ field: String) -> [String] {
        guard case .choices(let options, _)? = allFields.first(where: { $0.id == field })?.input else { return [] }
        return options.map(\.id)
    }

    private func choice(_ slot: Slot) -> (label: String, choice: Question.Choice)? {
        guard let field = allFields.first(where: { $0.id == slot.field }) else { return nil }
        switch field.input {
        case .choice(let choice): return (field.label, choice)
        case .settings(let settings):
            return settings.first { $0.id == slot.setting }.map { ($0.label, $0.choice) }
        case .choices, .text: return nil
        }
    }

    private func picked(_ slot: Slot) -> Question.Picked? {
        guard let setting = slot.setting else { return form.picked(slot.field) }
        return form.settings(slot.field)[setting]
    }

    private mutating func set(_ slot: Slot, _ picked: Question.Picked) {
        guard let setting = slot.setting else { return form.set(slot.field, .picked(picked)) }
        form.set(slot.field, .settings(form.settings(slot.field).merging([setting: picked]) { $1 }))
    }
}

extension Question.Choice {
    /// Few and short enough to sit side by side.
    fileprivate var isShort: Bool {
        !own && (2...3).contains(options.count)
            && options.allSatisfy { $0.label.count <= 18 && $0.description == nil }
    }

    /// What `picked` reads as.
    fileprivate func label(of picked: Question.Picked?) -> String? {
        switch picked {
        case .option(let id)?: options.first { $0.id == id }?.label
        case .own(let text)?: text.nonEmpty
        case nil: nil
        }
    }
}

extension String {
    fileprivate var nonEmpty: String? { isEmpty ? nil : self }
    fileprivate var isBlankText: Bool { trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
}
