import Foundation

/// A question as the user fills it in: each field's value, and what shows with them. It opens with what the question
/// says, and its answer holds a value for exactly the fields that show, which is what the daemon takes.
public struct QuestionForm: Sendable, Hashable {
    public let question: Question
    private var values: [String: QuestionAnswer.Given] = [:]

    public init(_ question: Question) {
        self.question = question
        open(question.fields)
        for offered in question.answers {
            if case .always(let fields) = offered.offer { open(fields) }
        }
    }

    /// Gives `fields`, and every field an option of theirs could reveal, what they open with.
    private mutating func open(_ fields: [Question.Field]) {
        for field in fields {
            values[field.id] = field.opensWith
            for option in field.options { open(option.reveals.fields) }
        }
    }

    public mutating func set(_ field: String, _ value: QuestionAnswer.Given) {
        values[field] = value
    }

    /// The text field's text.
    public func text(_ field: String) -> String {
        if case .text(let text) = values[field] { text } else { "" }
    }

    /// The choice's value; nil until the user chooses.
    public func picked(_ field: String) -> Question.Picked? {
        if case .picked(let picked) = values[field] { picked } else { nil }
    }

    /// The chosen options' ids.
    public func chosen(_ field: String) -> [String] {
        if case .chosen(let ids) = values[field] { ids } else { [] }
    }

    /// The settings' values.
    public func settings(_ field: String) -> [String: Question.Picked] {
        if case .settings(let values) = values[field] { values } else { [:] }
    }

    /// `fields`, each followed by the ones its chosen options reveal.
    public func visible(_ fields: [Question.Field]) -> [Question.Field] {
        fields.flatMap { field in [field] + reveals(of: field).flatMap { visible($0.fields) } }
    }

    /// What `field`'s chosen options reveal.
    private func reveals(of field: Question.Field) -> [Question.Reveals] {
        func reveals(_ choice: Question.Choice, _ picked: Question.Picked?) -> [Question.Reveals] {
            guard case .option(let id) = picked else { return [] }
            return choice.options.filter { $0.id == id }.map(\.reveals)
        }
        switch field.input {
        case .choice(let choice): return reveals(choice, picked(field.id))
        case .choices(let options, _):
            let chosen = chosen(field.id)
            return options.filter { chosen.contains($0.id) }.map(\.reveals)
        case .settings(let settings):
            let values = self.settings(field.id)
            return settings.flatMap { reveals($0.choice, values[$0.id]) }
        case .text: return []
        }
    }

    private func revealed(_ fields: [Question.Field]) -> [Question.Reveals] {
        visible(fields).flatMap(reveals(of:))
    }

    /// What's asked, with what the user chose so far.
    public var title: String { revealed(question.fields).compactMap(\.title).last ?? question.title }
    public var notes: [Question.Note] { question.notes + revealed(question.fields).flatMap(\.notes) }
    public var details: [Question.Detail] { question.details + revealed(question.fields).flatMap(\.details) }

    /// What an answer's own `fields` save as they're filled in; nil when they save nothing.
    public func saves(_ fields: [Question.Field]) -> (file: String, entry: String)? {
        guard let saves = revealed(fields).compactMap(\.saves).last else { return nil }
        let entry = saves.entry.map { part in
            switch part {
            case .text(let text): return text
            case .value(let field):
                return text(field).replacingOccurrences(of: "\\", with: "\\\\")
                    .replacingOccurrences(of: "\"", with: "\\\"")
            case .chosen(let field, let texts):
                guard case .option(let id) = picked(field) else { return "" }
                return texts[id] ?? ""
            }
        }
        return (saves.file, entry.joined())
    }

    /// The answer `offered` with what's filled in; nil while a field it needs has no value.
    public func answer(_ offered: Question.Offered, reason: String = "") -> QuestionAnswer? {
        let own: [Question.Field]
        switch offered.offer {
        case .deny(let takesReason):
            let reason = reason.trimmingCharacters(in: .whitespacesAndNewlines)
            return QuestionAnswer(.deny, reason: takesReason && !reason.isEmpty ? reason : nil)
        case .no, .dismiss: return QuestionAnswer(offered.offer.kind)
        case .always(let fields): own = fields
        case .once, .untilSettled, .session, .yes, .send: own = []
        }
        var filled: [String: QuestionAnswer.Given] = [:]
        for field in visible(question.fields) + visible(own) {
            guard let value = values[field.id], field.takes(value) else { return nil }
            filled[field.id] = value
        }
        return QuestionAnswer(offered.offer.kind, fields: filled)
    }
}

extension Question.Field {
    /// What it holds as it opens; nil for a choice the user has to make.
    fileprivate var opensWith: QuestionAnswer.Given? {
        switch input {
        case .choice(let choice): choice.chosen.map(QuestionAnswer.Given.picked)
        case .choices(_, let chosen): .chosen(chosen)
        case .text(let text): .text(text.value)
        case .settings(let settings):
            .settings(
                Dictionary(
                    settings.compactMap { setting in setting.choice.chosen.map { (setting.id, $0) } },
                    uniquingKeysWith: { first, _ in first }))
        }
    }

    fileprivate var options: [Question.Option] {
        switch input {
        case .choice(let choice): choice.options
        case .choices(let options, _): options
        case .settings(let settings): settings.flatMap(\.choice.options)
        case .text: []
        }
    }

    /// Whether `value` answers it: not an empty text where one is needed, nor a setting left open.
    fileprivate func takes(_ value: QuestionAnswer.Given) -> Bool {
        func isBlank(_ text: String) -> Bool { text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        func filled(_ picked: Question.Picked) -> Bool {
            switch picked {
            case .option: true
            case .own(let text): !isBlank(text)
            }
        }
        switch (input, value) {
        case (.choice, .picked(let picked)): return filled(picked)
        case (.choices, .chosen): return true
        case (.text(let text), .text(let value)): return !text.required || !isBlank(value)
        case (.settings(let settings), .settings(let values)):
            return settings.allSatisfy { values[$0.id].map(filled) ?? false }
        case (.choice, .text), (.choice, .chosen), (.choice, .settings), (.choices, .text), (.choices, .picked),
            (.choices, .settings), (.text, .chosen), (.text, .picked), (.text, .settings), (.settings, .text),
            (.settings, .chosen), (.settings, .picked):
            return false
        }
    }
}
