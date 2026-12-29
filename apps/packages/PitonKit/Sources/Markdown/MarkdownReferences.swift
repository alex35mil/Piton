import Foundation

/// A reference in a message's inline text: its run shows the label, and a copy gives `written`.
public struct MarkdownReference: Sendable, Hashable {
    public let reference: Reference
    /// What the message's text has for it.
    public let written: String
    /// Which of the message's references it is, so two of the same side by side stay two.
    let index: Int
}

/// The attribute a reference's run has.
public enum MarkdownReferenceAttribute: AttributedStringKey {
    public typealias Value = MarkdownReference
    public static let name = "piton.reference"
}

/// A user's text ready to parse: one character in place of each reference, so nothing in a path or a paste reads as Markdown.
/// The core's search does the same (`cli/src/search/text.rs`).
struct MarkedMarkdown {
    private let text: String
    private let references: [WrittenReference]

    /// `text` with `references` wherever it has them written.
    init(_ text: String, references: [WrittenReference]) {
        var marked = text
        // A paste can have another reference's text in it.
        let references = references.sorted { $0.written.utf8.count > $1.written.utf8.count }
        for (index, reference) in references.enumerated() {
            marked = marked.replacingOccurrences(of: reference.written, with: String(Self.mark(index)))
        }
        self.text = marked
        self.references = references
    }

    /// A message not sent yet: its references are written as what they point at.
    init(_ message: MessageText) {
        var marked = ""
        var references: [WrittenReference] = []
        for part in message.parts {
            switch part {
            case .text(let text): marked += text
            case .reference(let reference):
                marked.append(Self.mark(references.count))
                references.append(WrittenReference(written: reference.target, reference: reference))
            }
        }
        text = marked
        self.references = references
    }

    /// The text's segments, each paste one of its own.
    var segments: [MarkdownSegment] {
        guard !references.isEmpty else { return MarkdownSegment.split(text) }
        var segments: [MarkdownSegment] = []
        var between = ""
        for character in text {
            if case .paste(let paste)? = reference(for: character)?.reference {
                segments += MarkdownSegment.split(between) + [.paste(paste)]
                between = ""
            } else {
                between.append(character)
            }
        }
        return segments + MarkdownSegment.split(between)
    }

    /// Characters of Unicode's private plane, which texts don't use.
    private static let marks: UInt32 = 0xF0000

    private static func mark(_ index: Int) -> Character {
        Character(UnicodeScalar(marks + UInt32(clamping: min(index, 0xFFFD))) ?? "\u{FFFD}")
    }

    private func reference(for character: Character) -> WrittenReference? {
        guard let scalar = character.unicodeScalars.first, scalar.value >= Self.marks else { return nil }
        let index = Int(scalar.value - Self.marks)
        return references.indices.contains(index) ? references[index] : nil
    }

    /// Parsed `blocks` with the references back at their marks; in code, as written.
    func resolve(_ blocks: [MarkdownBlock]) -> [MarkdownBlock] {
        guard !references.isEmpty else { return blocks }
        var count = 0
        return blocks.map { resolve($0, &count) }
    }

    private func resolve(_ block: MarkdownBlock, _ count: inout Int) -> MarkdownBlock {
        switch block {
        case .heading(let level, let text): return .heading(level: level, text: resolve(text, &count))
        case .paragraph(let text): return .paragraph(resolve(text, &count))
        case .quote(let blocks): return .quote(blocks.map { resolve($0, &count) })
        case .rule: return .rule
        case .code(let code):
            return .code(
                MarkdownCode(language: code.language, code: written(code.code), closed: code.closed, kind: code.kind))
        case .diagram(let diagram): return .diagram(MarkdownDiagram(source: written(diagram.source)))
        case .list(let list):
            let items = list.items.map { item in
                MarkdownList.Item(task: item.task, blocks: item.blocks.map { resolve($0, &count) })
            }
            return .list(MarkdownList(kind: list.kind, items: items))
        case .table(let table):
            return .table(
                MarkdownTable(
                    columns: table.columns, header: table.header.map { resolve($0, &count) },
                    rows: table.rows.map { $0.map { resolve($0, &count) } }))
        }
    }

    private func written(_ text: String) -> String {
        text.reduce(into: "") { result, character in
            if let reference = reference(for: character) {
                result += reference.written
            } else {
                result.append(character)
            }
        }
    }

    private func resolve(_ text: AttributedString, _ count: inout Int) -> AttributedString {
        guard text.characters.contains(where: { reference(for: $0) != nil }) else { return text }
        var result = AttributedString()
        for run in text.runs {
            let code = run.inlinePresentationIntent?.contains(.code) ?? false
            var plain = ""
            func flush() {
                guard !plain.isEmpty else { return }
                result.append(AttributedString(plain, attributes: run.attributes))
                plain = ""
            }
            for character in text[run.range].characters {
                switch reference(for: character) {
                case nil: plain.append(character)
                case let found? where code: plain += found.written
                case let found?:
                    flush()
                    var label = AttributedString(found.reference.label, attributes: run.attributes)
                    label[MarkdownReferenceAttribute.self] = MarkdownReference(
                        reference: found.reference, written: found.written, index: count)
                    count += 1
                    result.append(label)
                }
            }
            flush()
        }
        return result
    }
}
