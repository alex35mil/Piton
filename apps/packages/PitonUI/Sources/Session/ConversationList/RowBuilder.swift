import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Builds each row's parts (`RowNode`) from its row, looking like the components they stand for (`PitonCard`,
/// `PitonBanner`, `PitonBadge`, `PitonDisclosure`): the same fonts, colors, and room, from the theme's tokens.
@MainActor
struct RowBuilder {
    let style: RowStyle
    let context: RowContext

    func node(_ row: ConversationRow) -> RowNode {
        let id = row.id
        switch row {
        case .entry(let entry, let turnCopy):
            switch entry {
            case .user(let user): return userMessage(user, row: id)
            case .assistant(let message): return agentMessage(message, row: id)
            case .tools(let run): return toolRun(run, row: id)
            case .summary(let summary): return summaryCard(summary, row: id)
            case .notice(let notice): return banner(notice.text, role: Role(notice.level), id: "notice")
            case .run(let run): return runLine(run, copy: turnCopy)
            case .other(let other): return .line("other", [.label(style.sectionLabel(other.role))])
            case .rotation(let rotation): return rotationDivider(rotation)
            case .carryOver(let carried): return carryOver(carried, row: id)
            case .agentMessage(let item):
                return agentMessages(item.messages.map { ($0, nil) }, fallback: item.timestamp, key: "agent")
            }
        case .tail(let tail):
            return self.tail(tail, row: id)
        case .end:
            return .gap(max(style.space.l - style.spacing, 0))
        }
    }

    // MARK: Parts several kinds of row share

    func text(_ document: MarkdownDocument, tone: MarkdownStyle.Tone, row: RowID) -> RowTextSource {
        .markdown(
            MarkdownText(
                document: document, style: tone == .primary ? style.markdown : style.pendingMarkdown,
                embeds: context.embeds(row, style: style)))
    }

    /// The text of a message of the user's, sent, pending, or queued, which folds when it's long. `last`: nothing follows it
    /// in its card, so its control takes clicks over the card's padding below it.
    func userText(
        _ id: String, _ message: String, _ document: MarkdownDocument, tone: MarkdownStyle.Tone, row: RowID, last: Bool
    ) -> RowNode {
        let fold = context.folds[message]
        let text = MarkdownText(
            document: document, style: tone == .primary ? style.markdown : style.pendingMarkdown,
            embeds: context.embeds(row, style: style, folding: context.codeFolding(in: message)))
        return .message(
            id, text,
            MessageFolding(
                message: message, fold: fold, codes: document.longCode, reachBelow: last ? style.space.m : 0
            ) { [context] in
                context.refold(message, keeping: fold.isOpen ? .below : .above) { $0.toggle() }
            })
    }

    func time(_ stamp: Int64?) -> LineItem? {
        stamp.map { .label(style.line(MessageTime.header($0, now: .now), font: style.label, color: style.dim)) }
    }

    /// Where a message of the user's sits, sent, pending, or queued: a little narrower than the column, against its
    /// trailing edge.
    func userSide(_ card: RowNode) -> RowNode {
        .trailing(card, share: 0.85)
    }

    /// The card a user's message is: sent, or pending (dimmed, its status in the header, its menu).
    func userCard(
        header: [LineItem], message: String, markdown: MarkdownDocument?, tone: MarkdownStyle.Tone, refusal: String?,
        images: [ImageSource], row: RowID, accent: PlatformColor, fill: CGFloat,
        menu: (@MainActor () -> [MenuEntry])?, key: String = "user"
    ) -> RowNode {
        let content = RowNode.column(
            [
                .line("\(key).header", header),
                markdown.map {
                    userText(
                        "\(key).text", message, $0, tone: tone, row: row, last: refusal == nil && images.isEmpty)
                },
                refusal.map {
                    .text(
                        "\(key).refusal",
                        .plain(
                            PlainText(
                                text: style.line($0, font: style.footnote, color: style.color(.danger)), wraps: true)))
                },
                images.isEmpty ? nil : .images("\(key).images", images),
            ], spacing: 6)
        let look = CardLook(
            fill: accent.withAlphaComponent(fill), marker: accent, menu: menu, hover: true)
        return userSide(.card(key, look, padding: style.space.m, content))
    }

    /// A message in the conversation as a row (`PitonBanner` `.row`).
    func banner(_ message: String, role: Role, id: String) -> RowNode {
        let color = style.color(role)
        let icon = BannerMeasure.icon(style)
        var look = CardLook(fill: style.tint(role))
        look.squareLeading = true
        return .card(
            id, look, padding: 0,
            .bar(
                "\(id).bar", color: color, inset: 0,
                .inset(
                    .line(
                        "\(id).line",
                        [
                            .symbol(role.symbol, size: icon, color: color),
                            .label(BannerMeasure.text(message, style: style), truncates: true, lines: 50),
                        ]), top: style.space.s, leading: style.space.m, bottom: style.space.s,
                    trailing: style.space.m)))
    }

}

extension ToolRun {
    /// Whether a call in it is running: its card's light sweeps.
    var running: Bool {
        switch progress {
        case .running: true
        case .finished, .stopped: false
        }
    }
}

extension PlatformFont {
    /// The same font, italic.
    static func italic(_ font: PlatformFont) -> PlatformFont {
        #if os(macOS)
            NSFontManager.shared.convert(font, toHaveTrait: .italicFontMask)
        #else
            font.fontDescriptor.withSymbolicTraits(.traitItalic).map { UIFont(descriptor: $0, size: font.pointSize) }
                ?? font
        #endif
    }
}
