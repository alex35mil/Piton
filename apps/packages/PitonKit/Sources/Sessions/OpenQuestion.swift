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
        /// Why not, for the agent, which goes on with it.
        case deny
    }

    /// How what shows now is laid out, and what ↩ does in it.
    public enum Arrangement: Sendable, Hashable {
        /// Fields over buttons: the keys move between the fields, and ⌘↩ sends from any of them.
        case form(ReturnKey)
        /// Rows to choose from, numbered: ↩ chooses the one the keys are on.
        case list
    }

    /// What ↩ does in a form.
    public enum ReturnKey: Sendable, Hashable {
        /// It sends, as ⌘↩ does.
        case sends
        /// It chooses the field the keys are on, since one of them opens a step: ↩ goes into it, so it never sends.
        case choosesRow
    }

    /// What choosing a row comes to, past this question's own state.
    public enum Outcome: Sendable, Hashable {
        case stays
        case answer(QuestionAnswer)
        case open(String)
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
            /// The page the question is about.
            case link
            /// Opens the step where the user says why not.
            case denyWithReason
            case change
            /// What ends a step.
            case useOwn(Slot)
            case save
            case tellAgent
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
            /// A page to open, by its address.
            case link(String)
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
        /// The row the keys were on: where they go back to.
        let from: Row.ID?
    }

    public private(set) var form: QuestionForm
    private var opened: [Opened] = []
    /// The row the keys are on; nil only in a form with no fields.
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
                    id: .tellAgent, label: "Deny and tell the agent", control: .action,
                    place: .answers(.primary(losesWork: false))),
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
        case .action?, .options?, .value?, .check?, .option?, .link?, nil: false
        }
    }

    /// Whether the text being typed can have several lines. A pattern or a one-line input can't.
    public var takesNewline: Bool {
        guard let row = highlightedRow, case .text(let text) = row.control else { return false }
        switch row.id {
        case .ownText, .reason: return true
        case .field, .setting, .option, .own, .answer, .link, .denyWithReason, .change, .useOwn, .save, .tellAgent:
            return text.multiline
        }
    }

    public var arrangement: Arrangement {
        switch step {
        case .options?: return .list
        case .own?, .deny?: return .form(.sends)
        case .always?: return .form(returnKey(alwaysFields))
        case nil: break
        }
        switch question.questionClass {
        case .approval, .notice: return .list
        case .input:
            // A page with nothing to fill in: it and the answers are what there is to choose from.
            if question.link != nil, question.fields.isEmpty { return .list }
            return directChoice == nil && (offered(.send) != nil || question.link != nil)
                ? .form(returnKey(question.fields)) : .list
        }
    }

    /// What ↩ does in a form of `fields`. From all that may be asked, not from the rows as they show, so it doesn't change
    /// while the form is filled in: a short choice opens its options until it has an answer, then it's a switch, and an
    /// option can reveal a field that opens a step.
    private func returnKey(_ fields: [Question.Field]) -> ReturnKey {
        fields.contains(where: opensStep) ? .choosesRow : .sends
    }

    /// Whether `field`, or one its options reveal, chosen or not, opens a step.
    private func opensStep(_ field: Question.Field) -> Bool {
        let itself =
            switch field.input {
            case .settings: true
            case .choice(let choice): choice.chosen == nil || !choice.isShort
            case .choices, .text: false
            }
        return itself || field.options.contains { $0.reveals.fields.contains(where: opensStep) }
    }

    /// The rows the keys move over: a form's buttons have keys of their own.
    public var stops: [Row] {
        switch arrangement {
        case .form: rows.filter { $0.place == .content }
        case .list: rows
        }
    }

    /// The rows chosen by number: a list's, but for its fields.
    public var numbered: [Row] {
        switch arrangement {
        case .form: []
        case .list:
            rows.filter { row in
                switch row.control {
                case .action, .option, .link: true
                case .options, .value, .check, .text: false
                }
            }
        }
    }

    /// A form's own button, which ⌘↩ presses from any of its fields.
    public var sendRow: Row.ID? {
        switch arrangement {
        case .list: return nil
        case .form: break
        }
        switch step {
        case .own(let slot)?: return .useOwn(slot)
        case .always?: return .save
        case .deny?: return .tellAgent
        case .options?: return nil
        case nil: return offered(.send) == nil ? nil : .answer(.send)
        }
    }

    /// The button ↩ presses in a form, or the page it opens; nil where ↩ chooses the row the keys are on.
    public var submitRow: Row.ID? {
        switch arrangement {
        case .list, .form(.choosesRow): return nil
        case .form(.sends): break
        }
        // On the page's row ↩ opens the page, every time: it never sends from there.
        if step == nil, question.link != nil, sendRow == nil || highlighted == .link { return .link }
        return sendRow
    }

    /// The answer that says no: Deny, Skip, Not now.
    public var refusalRow: Row.ID? { questionRows.first { $0.place == .answers(.refusal) }?.id }

    /// Says no at once, from a step too.
    public mutating func refuse() -> Outcome {
        guard case .answer(let kind)? = refusalRow else { return .stays }
        return give(kind)
    }

    /// Whether choosing the row opens a step.
    public func opens(_ id: Row.ID) -> Bool {
        switch id {
        case .setting, .own, .denyWithReason: return true
        case .field:
            if case .value? = row(id)?.control { return true }
            return false
        case .answer(let kind):
            switch offered(kind)?.offer {
            case .always(let fields)?: return !fields.isEmpty
            case .once?, .untilSettled?, .session?, .deny?, .yes?, .no?, .send?, .dismiss?, nil: return false
            }
        case .option, .ownText, .reason, .link, .change, .useOwn, .save, .tellAgent: return false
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
        // The page it's about comes before what's brought back from there.
        let page = question.link.map { Row(id: .link, label: "Open page", control: .link($0)) }
        return [page].compactMap(\.self) + content + answerRows
    }

    /// The question's own answers, then what only looks.
    private var answerRows: [Row] {
        var answers = question.answers.filter { directChoice == nil || $0.id != .send }.flatMap { offered in
            guard case .deny(reason: true) = offered.offer else { return [answerRow(offered)] }
            // Two answers: what each does to the run is the difference, so each says it.
            var deny = answerRow(offered)
            deny.description = "Stops the run"
            return [
                deny,
                Row(
                    id: .denyWithReason, label: "\(offered.label) with a reason…",
                    description: "The agent reads it and goes on", control: .action, place: .answers(.other)),
            ]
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
        case .deny, .no: weight = .refusal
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

    /// Where the keys start on what shows now: a form's first field; a list's chosen or recommended option, else its
    /// first answer.
    private var home: Row.ID? {
        if case .options(let slot)? = step, case .option(let id)? = picked(slot) { return .option(slot, id) }
        if step == nil, let direct = directChoice, let option = direct.choice.options.first(where: \.recommended) {
            return .option(direct.slot, option.id)
        }
        switch arrangement {
        case .form: return stops.first?.id
        case .list: return numbered.first?.id
        }
    }

    /// The keys' next row (`count` 1) or the one before (-1), around the ends.
    public mutating func move(by count: Int) {
        let ids = stops.map(\.id)
        guard !ids.isEmpty else { return }
        guard let now = highlighted.flatMap(ids.firstIndex(of:)) else {
            highlighted = count > 0 ? ids.first : ids.last
            return
        }
        highlighted = ids[(now + count + ids.count) % ids.count]
    }

    public mutating func highlight(_ id: Row.ID) {
        if stops.contains(where: { $0.id == id }) { highlighted = id }
    }

    /// Back a step; false on the question itself.
    public mutating func back() -> Bool {
        guard let last = opened.popLast() else { return false }
        highlighted = last.from
        return true
    }

    private mutating func open(_ step: Step) {
        opened.append(Opened(step: step, from: highlighted))
        highlighted = home
    }

    /// The row whose switch a key flips from any row: the only one there is.
    public var switchRow: Row.ID? {
        let switches = rows.filter { row in
            switch row.control {
            case .options: true
            case .action, .value, .check, .option, .text, .link: false
            }
        }
        return switches.count == 1 ? switches.first?.id : nil
    }

    /// Changes the one switch to its next option, around the end; the keys stay on their row.
    public mutating func flipSwitch() {
        guard let id = switchRow, case .options(let options, let chosen)? = row(id)?.control else { return }
        let now = options.firstIndex { $0.id == chosen } ?? 0
        pick(options[(now + 1) % options.count].id, in: id)
    }

    /// What → (`count` 1) and ← (-1) do on the row the keys are on.
    private enum Sideways {
        case pick(String, Row.ID)
        case open(Row.ID)
        case back
    }

    private func sideways(_ count: Int) -> Sideways? {
        if let row = highlightedRow, case .options(let options, let chosen) = row.control {
            guard let now = options.firstIndex(where: { $0.id == chosen }), options.indices.contains(now + count) else {
                return nil
            }
            return .pick(options[now + count].id, row.id)
        }
        if count > 0 { return highlighted.flatMap { opens($0) ? .open($0) : nil } }
        return step == nil ? nil : .back
    }

    public func canGoSideways(_ count: Int) -> Bool { sideways(count) != nil }

    /// → into the list the row opens, ← back out of it; on a switch, to the option on that side.
    public mutating func goSideways(_ count: Int) -> Outcome {
        switch sideways(count) {
        case .pick(let option, let id)?: pick(option, in: id)
        case .open(let id)?: return choose(id)
        case .back?: _ = back()
        case nil: break
        }
        return .stays
    }

    /// Whether Space does something on the row the keys are on.
    public var canToggle: Bool {
        guard let row = highlightedRow else { return false }
        switch row.control {
        case .check, .options, .link: return true
        case .value, .action: return opens(row.id)
        // A question's own choice is answered by ↩ or a number.
        case .option: return step != nil
        case .text: return false
        }
    }

    /// What Space does: ticks a box, flips a switch, opens a list, or picks in one. It never answers the question.
    public mutating func toggleRow() -> Outcome {
        guard canToggle, let id = highlighted else { return .stays }
        return choose(id)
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
        case .setting, .option, .own, .answer, .link, .denyWithReason, .change, .useOwn, .save, .tellAgent: ""
        }
    }

    public mutating func setText(_ id: Row.ID, _ text: String) {
        switch id {
        case .field(let field): form.set(field, .text(text))
        case .ownText(let slot): ownTexts[slot] = text
        case .reason: reason = text
        case .setting, .option, .own, .answer, .link, .denyWithReason, .change, .useOwn, .save, .tellAgent: break
        }
    }

    /// Picks `option` in the switch `id`.
    public mutating func pick(_ option: String, in id: Row.ID) {
        if case .field(let field) = id { form.set(field, .picked(.option(option))) }
    }

    /// What ⌘↩ does: sends a form from any of its fields.
    public mutating func send() -> Outcome { sendRow.map { press($0) } ?? .stays }

    /// Presses a form's button, with what's filled in.
    private mutating func press(_ button: Row.ID) -> Outcome {
        let before = highlighted
        let outcome = choose(button)
        // Still here, on the same field: it's what's missing, so its options open.
        if outcome == .stays, step == nil, let before, before == highlighted, opens(before) { return choose(before) }
        return outcome
    }

    /// What ↩ does: sends a form from any of its fields, or chooses the row the keys are on in a list and in a form with
    /// a field that opens a step. From such a form's text, and from a list's field, it goes on.
    public mutating func submit() -> Outcome {
        switch arrangement {
        case .form(.sends): return submitRow.map { press($0) } ?? .stays
        case .form(.choosesRow):
            guard !isTyping, let id = highlighted else {
                move(by: 1)
                return .stays
            }
            return choose(id)
        case .list:
            if let id = highlighted, numbered.contains(where: { $0.id == id }) { return choose(id) }
            highlighted = numbered.first?.id
            return .stays
        }
    }

    /// Chooses a row, as a click or a tap does.
    public mutating func choose(_ id: Row.ID) -> Outcome {
        guard let row = row(id) else { return .stays }
        highlight(id)
        switch id {
        case .field(let field):
            switch row.control {
            case .options(let options, let chosen):
                let now = options.firstIndex { $0.id == chosen } ?? 0
                pick(options[(now + 1) % options.count].id, in: id)
            case .value: open(.options(Slot(field)))
            case .text, .action, .check, .option, .link: break
            }
        case .setting(let slot): open(.options(slot))
        case .option(let slot, let option): return choose(option: option, in: slot, control: row.control)
        case .own(let slot):
            if case .own(let text)? = picked(slot), ownTexts[slot] == nil { ownTexts[slot] = text }
            open(.own(slot))
        case .useOwn(let slot): return useOwn(slot)
        case .ownText, .reason: break
        case .tellAgent:
            guard !reason.isBlankText else {
                highlighted = .reason
                return .stays
            }
            return deny(reason: reason)
        case .denyWithReason: open(.deny)
        case .answer(let kind): return give(kind)
        case .save: return give(.always)
        case .link:
            guard let link = question.link else { return .stays }
            // On to what's brought back from there, or to the answer that says it's done.
            if let next = stops.first(where: { $0.id != .link }) { highlighted = next.id }
            return .open(link)
        case .change: return .showChange
        }
        return .stays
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
        case .always(let fields) where step == nil && !fields.isEmpty:
            open(.always)
            return .stays
        case .always(let fields): own = fields
        case .deny, .once, .untilSettled, .session, .yes, .no, .send, .dismiss: break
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
