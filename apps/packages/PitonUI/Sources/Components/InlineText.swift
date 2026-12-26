import SwiftUI

/// A short text whose names in backticks (a tool, a file, a host) are inline code: the code font on a rounded fill, as in a
/// message (`MarkdownText`). A mark without its pair stays as written. The color is the caller's.
struct PitonInlineText: View {
    let text: String
    let size: TextSize
    let weight: Font.Weight
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(_ text: String, size: TextSize, weight: Font.Weight = .regular) {
        self.text = text
        self.size = size
        self.weight = weight
    }

    enum Part: Hashable {
        case text(String)
        case code(String)
    }

    var body: some View {
        let parts = Self.parts(text)
        let room = theme.space.xs / 2
        let whole = parts.enumerated().reduce(Text(verbatim: "")) { whole, part in
            Text("\(whole)\(drawn(part.element, beforeCode: Self.isCode(parts, at: part.offset + 1), room: room))")
        }
        Group {
            if parts.contains(where: { if case .code = $0 { true } else { false } }) {
                whole.textRenderer(
                    CodeFill(
                        color: theme.color("markdown.code.background"), radius: theme.corner(.s) * 0.75, room: room))
            } else {
                whole
            }
        }
        .accessibilityLabel(Self.plain(text))
    }

    /// Without the marks, for what's read aloud.
    static func plain(_ text: String) -> String {
        parts(text).map { part in
            switch part {
            case .text(let text), .code(let text): text
            }
        }
        .joined()
    }

    static func parts(_ text: String) -> [Part] {
        var pieces = text.components(separatedBy: "`")
        // An odd mark is the text's own.
        if pieces.count.isMultiple(of: 2) {
            let last = pieces.removeLast()
            pieces[pieces.count - 1] += "`" + last
        }
        return pieces.enumerated().compactMap { at, piece in
            if at.isMultiple(of: 2) { return piece.isEmpty ? nil : .text(piece) }
            return piece.isEmpty ? .text("``") : .code(piece)
        }
    }

    private static func isCode(_ parts: [Part], at index: Int) -> Bool {
        guard parts.indices.contains(index), case .code = parts[index] else { return false }
        return true
    }

    /// The room on each side of a name is kerning on the character before it and on its last: the fill's, and as much past
    /// it.
    private func drawn(_ part: Part, beforeCode: Bool, room: CGFloat) -> Text {
        switch part {
        case .text(let text):
            let font = typography.content(size).weight(weight)
            guard beforeCode, let last = text.last else { return Text(verbatim: text).font(font) }
            let head = Text(verbatim: String(text.dropLast())).font(font)
            return Text("\(head)\(Text(verbatim: String(last)).font(font).kerning(room * 2))")
        case .code(let name):
            let font = typography.data(size)
            let head = Text(verbatim: String(name.dropLast())).font(font).customAttribute(CodeMark(isEnd: false))
            let end = Text(verbatim: String(name.suffix(1))).font(font).kerning(room * 2)
                .customAttribute(CodeMark(isEnd: true))
            return Text("\(head)\(end)")
        }
    }
}

/// On a name's text; its last character has the room after it as kerning.
private struct CodeMark: TextAttribute {
    let isEnd: Bool
}

/// Draws one fill per stretch of a name on a line, then the text.
private struct CodeFill: TextRenderer {
    let color: Color
    let radius: CGFloat
    let room: CGFloat

    func draw(layout: Text.Layout, in context: inout GraphicsContext) {
        for line in layout {
            var name: CGRect?
            func fill() {
                guard let rect = name else { return }
                context.fill(
                    Path(roundedRect: rect.insetBy(dx: -room, dy: 0), cornerRadius: radius, style: .continuous),
                    with: .color(color))
                name = nil
            }
            for run in line {
                guard let mark = run[CodeMark.self] else {
                    fill()
                    continue
                }
                var rect = run.typographicBounds.rect
                if mark.isEnd { rect.size.width -= room * 2 }
                name = name.map { $0.union(rect) } ?? rect
                if mark.isEnd { fill() }
            }
            fill()
            context.draw(line)
        }
    }
}
