import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// The conversation's messages as rows: the user's, the agent's, and the run line that closes a turn.
extension RowBuilder {
    /// The user's message as a card: You, its time, how it was delivered, its copy at the corner on hover; its text and
    /// images.
    func userMessage(_ user: UserDisplay, row: RowID) -> RowNode {
        var header: [LineItem] = [.label(style.sectionLabel("You", color: style.accent))]
        if let time = time(user.item.timestamp) { header.append(time) }
        switch user.item.delivery {
        case .steer?: header.append(.badge("Steered", role: .accent))
        case .followUp?: header.append(.badge("Follow-up", role: .info))
        case nil: break
        }
        header.append(.spacer(min: style.space.s))
        let text = user.text
        if !text.isEmpty { header.append(.copy(label: "Copy message", hover: true, text: { text })) }
        let images = user.images.map { ImageSource.session(context.session, $0.id) }
        return userCard(
            header: header, message: text, markdown: user.markdown, tone: .primary, refusal: nil, images: images,
            row: row,
            accent: style.accent, fill: 0.08, menu: nil)
    }

    /// An agent message: the robot, Agent, its time; its text; its error as a banner.
    func agentMessage(_ message: AssistantDisplay, row: RowID) -> RowNode {
        var header: [LineItem] = [
            .robot(size: RowLayouts.robotSize(style), color: style.dim), .label(style.sectionLabel("Agent")),
        ]
        if let time = time(message.item.timestamp) { header.append(time) }
        return .inset(
            .column(
                [
                    .line("agent.header", header),
                    message.markdown.map { .text("agent.text", text($0, tone: .primary, row: row)) },
                    message.item.error.map { banner($0, role: .danger, id: "agent.error") },
                ], spacing: 8),
            top: 4, bottom: 4)
    }

    /// A run's end, led by its turn's copy when it has one.
    func runLine(_ run: RunItem, copy: TurnCopy?) -> RowNode {
        let color: PlatformColor =
            switch run.outcome {
            case .done: style.dim
            case .aborted: style.color(.warning)
            case .failed: style.color(.danger)
            }
        var items: [LineItem] = []
        if let copy {
            let store = context.store
            let session = context.session
            items.append(
                .copy(label: "Copy response", hover: false) {
                    store.models[session]?.displays.last { $0.id == copy.message }.map { display in
                        switch display {
                        case .assistant(let message): message.item.text
                        case .user, .tool, .summary, .notice, .run, .other, .rotation, .carryOver, .agentMessage: ""
                        }
                    } ?? ""
                })
        }
        items.append(.label(style.line(run.text, font: style.caption, color: color), truncates: true))
        // As far below its message as a paragraph is from the one before, and further from what follows: both from the
        // gap between rows, so the top can be negative, reaching into the gap above (as SwiftUI's padding does).
        return .inset(
            .line("run", items), top: style.space.s + style.lineSpacing - style.spacing,
            bottom: max(style.space.xl - style.spacing, 0))
    }
}
