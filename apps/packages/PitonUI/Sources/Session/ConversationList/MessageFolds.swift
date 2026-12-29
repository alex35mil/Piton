import Foundation
import PitonKit

/// What's open of one long message of the user's. A new one is folded, and so is its long code.
struct MessageFold: Equatable {
    /// How many lines of its text a folded message shows, and the most it has without folding: the room between the two
    /// means a fold always hides something worth hiding.
    static let shown = 16
    static let most = 20

    private(set) var isOpen = false
    /// Its open code blocks, by their code: two with the same code open together, as diagrams do by their source.
    private(set) var openCode: Set<String> = []

    mutating func toggle() { isOpen.toggle() }

    /// A block opened in a folded message opens the message too: past its cut, the block would show no more than before.
    mutating func toggleCode(_ code: String) {
        if openCode.remove(code) == nil { open(code: code) }
    }

    mutating func open(code: String? = nil) {
        isOpen = true
        if let code { openCode.insert(code) }
    }

    mutating func openAll(codes: [String]) {
        isOpen = true
        openCode.formUnion(codes)
    }

    mutating func foldAll() { self = MessageFold() }
}

/// What's open of a session's long messages, by their text: what a message has in common while it's pending, queued, and
/// sent (one delivered from the queue has no client id), so it stays open as it lands.
struct MessageFolds {
    private var folds: [String: MessageFold] = [:]

    subscript(message: String) -> MessageFold {
        get { folds[message] ?? MessageFold() }
        set { folds[message] = newValue == MessageFold() ? nil : newValue }
    }
}

/// What keeps its place on screen as a message opens or folds.
enum FoldAnchor {
    /// What's above the part that opens.
    case above
    /// What's below the part that folds: its control, under the pointer.
    case below
    /// Folding without a pointer: what's below when the message's end shows, else its top.
    case nearest
}

/// How a message's text folds, as its row is built: what's open of it, its long code, and what its control does.
struct MessageFolding {
    let message: String
    let fold: MessageFold
    let codes: [MarkdownCode]
    /// How far below its control takes clicks and taps.
    let reachBelow: CGFloat
    let toggle: @MainActor () -> Void
}

/// A placed message that has something to fold: where its text and control are in the row's space.
struct PlacedFold {
    /// Its text's part.
    let id: String
    let message: String
    let fold: MessageFold
    let codes: [MarkdownCode]
    /// Whether the message itself folds, or only code in it.
    let isLong: Bool
    /// How much of its text shows.
    let shown: CGFloat
    let frame: CGRect

    /// Whether its text is cut.
    var isCut: Bool { isLong && !fold.isOpen }
    /// Whether anything in it is folded.
    var hidesSome: Bool { isCut || codes.contains { !fold.openCode.contains($0.code) } }
}

extension MarkdownDocument {
    /// The code blocks that fold in a message whose code does, those in lists and quotes too.
    var longCode: [MarkdownCode] { Self.longCode(in: blocks) }

    private static func longCode(in blocks: [MarkdownBlock]) -> [MarkdownCode] {
        blocks.flatMap { block -> [MarkdownCode] in
            switch block {
            case .code(let code): CodeFold.isLong(code) ? [code] : []
            case .quote(let blocks): longCode(in: blocks)
            case .list(let list): list.items.flatMap { longCode(in: $0.blocks) }
            case .heading, .paragraph, .table, .rule, .diagram: []
            }
        }
    }
}

extension ConversationRow {
    /// The texts of the user's messages it shows.
    var messages: [String] {
        switch self {
        case .entry(.user(let user), _): [user.text]
        case .tail(let tail): tail.pending.map(\.message.text.plain) + tail.queue.map(\.text)
        case .entry(.assistant, _), .entry(.tools, _), .entry(.summary, _), .entry(.notice, _), .entry(.run, _),
            .entry(.other, _), .entry(.rotation, _), .entry(.carryOver, _), .entry(.agentMessage, _), .end:
            []
        }
    }
}
