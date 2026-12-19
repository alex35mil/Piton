import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Where a row's parts go, worked out from its row and width alone: the one layout its height and its view both come
/// from, on either platform. Frames are in the row's content space: x from the column's content edge, y from the row's
/// top. The room between rows (`RowStyle.spacing`) isn't in `height`.
struct RowLayout: Equatable {
    var height: CGFloat = 0
    /// The card behind the row, when it has one.
    var card: CGRect?
    /// The bar at a card's leading edge, centered on its heading.
    var marker: CGRect?
    /// The heading line: who sent it, when, its badges.
    var header: CGRect?
    /// The message's text, at its layout width: its text view sits `bleed` past it on each side.
    var text: CGRect?
    /// An error or notice, as a banner row.
    var banner: CGRect?
    /// A one-line row's line (a run's end), or a placeholder's label.
    var line: CGRect?
}

/// The rows the conversation draws natively, by what they show.
enum RowKind: String, CaseIterable {
    case agent, user, run, notice, placeholder, end
}

extension ConversationRow {
    var kind: RowKind {
        switch self {
        case .entry(let entry, _):
            switch entry {
            case .assistant: .agent
            case .user: .user
            case .run: .run
            case .notice: .notice
            case .tools, .summary, .other, .rotation, .carryOver, .agentMessage: .placeholder
            }
        case .tail: .placeholder
        case .end: .end
        }
    }
}

/// Lays rows out. Text is measured without a view (`TextMeasurer`), each row's kept so a message that streams lays out
/// only its changed pieces again.
@MainActor
final class RowLayouts {
    private var measurers: [RowID: TextMeasurer] = [:]
    /// What draws a row's code blocks and diagrams: the list's, since they open the window's Inspector and switch a
    /// diagram's page in that row.
    let embeds: @MainActor (RowID) -> MarkdownEmbeds

    init(embeds: @escaping @MainActor (RowID) -> MarkdownEmbeds) {
        self.embeds = embeds
    }

    /// A message's text source in `row`.
    func source(_ document: MarkdownDocument, tone: MarkdownStyle.Tone, row: RowID, style: RowStyle) -> MarkdownText {
        MarkdownText(
            document: document, style: tone == .primary ? style.markdown : style.pendingMarkdown, embeds: embeds(row))
    }

    /// `row`'s layout at `width`.
    func layout(_ row: ConversationRow, width: CGFloat, style: RowStyle) -> RowLayout {
        let width = max(width, 1)
        switch row {
        case .entry(let entry, _):
            switch entry {
            case .assistant(let message):
                return agent(message, id: row.id, width: width, style: style)
            case .user(let user):
                return self.user(user, id: row.id, width: width, style: style)
            case .run:
                return Self.run(width: width, style: style)
            case .notice(let notice):
                return Self.notice(notice.text, width: width, style: style)
            case .tools, .summary, .other, .rotation, .carryOver, .agentMessage:
                return Self.placeholder(width: width, style: style)
            }
        case .tail:
            return Self.placeholder(width: width, style: style)
        case .end:
            return RowLayout(height: max(style.space.l - style.spacing, 0))
        }
    }

    /// A message's text height at `width`: its source laid out by its row's measurer.
    func measure(_ source: MarkdownText, id: RowID, width: CGFloat) -> CGFloat {
        let measurer = measurers[id] ?? TextMeasurer()
        measurers[id] = measurer
        return measurer.height(source, width: width)
    }

    /// Lets go of the measurers of rows no longer in `ids`.
    func prune(keeping ids: Set<RowID>) {
        measurers = measurers.filter { ids.contains($0.key) }
    }

    // MARK: Kinds

    /// An agent message: its header (the robot, "Agent", its time), its text, its error. 4 pt above and below; 8 between.
    private func agent(_ message: AssistantDisplay, id: RowID, width: CGFloat, style: RowStyle) -> RowLayout {
        var layout = RowLayout()
        var y: CGFloat = 4
        let header = Self.agentHeaderHeight(style)
        layout.header = CGRect(x: 0, y: y, width: width, height: header)
        y += header
        if let markdown = message.markdown {
            y += 8
            let height = measure(source(markdown, tone: .primary, row: id, style: style), id: id, width: width)
            layout.text = CGRect(x: 0, y: y, width: width, height: height)
            y += height
        }
        if let error = message.item.error {
            y += 8
            let height = NativeBanner.height(error, width: width, style: style)
            layout.banner = CGRect(x: 0, y: y, width: width, height: height)
            y += height
        }
        layout.height = y + 4
        return layout
    }

    static func agentHeaderHeight(_ style: RowStyle) -> CGFloat {
        max(style.labelLine, robotSize(style))
    }

    /// The robot beside "Agent": a little larger than the label.
    static func robotSize(_ style: RowStyle) -> CGFloat {
        ceil(style.typography.points(.label) * 1.2)
    }

    /// The user's message as a card: its header (You, its time, how it was delivered), its text, with the card's room
    /// around; 6 pt between.
    private func user(_ user: UserDisplay, id: RowID, width: CGFloat, style: RowStyle) -> RowLayout {
        var layout = RowLayout()
        let pad = style.space.m
        let inner = max(width - pad * 2, 1)
        var y = pad
        let header = Self.userHeaderHeight(style)
        layout.header = CGRect(x: pad, y: y, width: inner, height: header)
        layout.marker = Self.marker(centeredOn: y + header / 2, style: style)
        y += header
        if let markdown = user.markdown {
            y += 6
            let height = measure(source(markdown, tone: .primary, row: id, style: style), id: id, width: inner)
            layout.text = CGRect(x: pad, y: y, width: inner, height: height)
            y += height
        }
        layout.height = y + pad
        layout.card = CGRect(x: 0, y: 0, width: width, height: layout.height)
        return layout
    }

    /// A card's heading with a badge: as tall as the badge.
    static func userHeaderHeight(_ style: RowStyle) -> CGFloat {
        NativeBadge.height(style)
    }

    /// The marker's bar, centered on a heading's center line.
    static func marker(centeredOn y: CGFloat, style: RowStyle) -> CGRect {
        CGRect(x: 0, y: y - style.space.l / 2, width: style.markerWidth, height: style.space.l)
    }

    /// A run's end: one caption line, as far below its message as a paragraph is from the one before, and further from
    /// what comes next (`RunLineView`).
    private static func run(width: CGFloat, style: RowStyle) -> RowLayout {
        let top = max(style.space.s + style.lineSpacing - style.spacing, 0)
        let bottom = max(style.space.xl - style.spacing, 0)
        return RowLayout(
            height: top + style.captionLine + bottom,
            line: CGRect(x: 0, y: top, width: width, height: style.captionLine))
    }

    private static func notice(_ text: String, width: CGFloat, style: RowStyle) -> RowLayout {
        let height = NativeBanner.height(text, width: width, style: style)
        return RowLayout(height: height, banner: CGRect(x: 0, y: 0, width: width, height: height))
    }

    /// A row not drawn natively yet: a card with its kind's label.
    private static func placeholder(width: CGFloat, style: RowStyle) -> RowLayout {
        let pad = style.space.m
        let height = pad * 2 + style.labelLine
        return RowLayout(
            height: height, card: CGRect(x: 0, y: 0, width: width, height: height),
            line: CGRect(x: pad, y: pad, width: max(width - pad * 2, 1), height: style.labelLine))
    }
}

/// A text's height without a view: a text source laid out by TextKit 2 at a width, as `TextKitView.measure` lays it out
/// (the same container, the same fragment delegate), so the height a row gets is the height its text view draws. Only
/// the pieces from the first one that changed are laid out again, as `TextState` does for a view.
@MainActor
final class TextMeasurer {
    private let storage = NSTextContentStorage()
    private let text = NSTextStorage()
    private let manager = NSTextLayoutManager()
    private let container = NSTextContainer(size: CGSize(width: 1, height: CGFloat.greatestFiniteMagnitude))
    private var pieces: [(key: AnyHashable, length: Int)] = []
    private var style: MarkdownStyle?
    private var width: CGFloat = -1
    private var measured: CGFloat?

    init() {
        container.lineFragmentPadding = 0
        manager.textContainer = container
        manager.delegate = DecoratingLayout.shared
        storage.textStorage = text
        storage.addTextLayoutManager(manager)
    }

    func height(_ source: MarkdownText, width: CGFloat) -> CGFloat {
        if style != source.style {
            pieces = []
            style = source.style
            measured = nil
        }
        if width != self.width {
            self.width = width
            container.size = CGSize(width: width, height: CGFloat.greatestFiniteMagnitude)
            manager.invalidateLayout(for: manager.documentRange)
            measured = nil
        }
        let next = source.pieces(width: width)
        var same = 0
        var offset = 0
        while same < pieces.count, same < next.count, pieces[same].key == next[same].key {
            offset += pieces[same].length
            same += 1
        }
        if same < pieces.count || same < next.count {
            let tail = NSMutableAttributedString()
            var kept = Array(pieces[..<same])
            for piece in next[same...] {
                let made = piece.make()
                tail.append(made)
                kept.append((piece.key, made.length))
            }
            storage.performEditingTransaction {
                text.replaceCharacters(in: NSRange(location: offset, length: text.length - offset), with: tail)
            }
            pieces = kept
            measured = nil
        }
        if let measured { return measured }
        manager.ensureLayout(for: manager.documentRange)
        let height = ceil(manager.usageBoundsForTextContainer.height) + source.vertical * 2
        measured = height
        return height
    }
}
