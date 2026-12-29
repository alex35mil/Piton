import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

extension Reference {
    /// The symbol its chip has before the label, beside text at `size` points.
    @MainActor
    func symbol(size: CGFloat, color: PlatformColor) -> PlatformImage? {
        switch self {
        case .file: symbolImage("doc", size: size * 0.85, color: color)
        case .agent: robotImage(size: size * 0.95, color: color)
        case .paste: symbolImage("text.alignleft", size: size * 0.85, color: color)
        }
    }

    /// What its tooltip says: a file's whole path, an agent's whole name, the beginning of a paste.
    var tooltip: String {
        switch self {
        case .file(let path): return path
        case .agent(_, let name): return name
        case .paste(let paste):
            let start = paste.text.trimmingCharacters(in: .whitespacesAndNewlines).prefix(400)
            let lines = start.split(whereSeparator: \.isNewline).prefix(4).map { $0.prefix(80) }
            return lines.joined(separator: "\n") + "…"
        }
    }
}

/// A reference in a text view's text: on its symbol's character and its label.
final class ReferenceMark: NSObject, @unchecked Sendable {
    let reference: Reference
    let fill: InlineCodeMark

    init(_ reference: Reference, fill: InlineCodeMark) {
        self.reference = reference
        self.fill = fill
    }
}

extension NSAttributedString.Key {
    /// A reference's run (`ReferenceMark`).
    static let pitonReference = NSAttributedString.Key("piton.reference")
    /// Characters that are only drawn, a reference's symbol: a search of the text passes over them.
    static let pitonSymbol = NSAttributedString.Key("piton.symbol")
}

/// What a text's references do, as the view around the text (or the box it's in) offers it.
struct ReferenceOffer {
    /// Whether what the reference points at can be opened now.
    let canOpen: @MainActor (Reference) -> Bool
    let open: @MainActor (Reference) -> Void
    /// Where its tooltip shows: the whole of what it points at.
    let actions: @MainActor () -> ActionHandler?
}

/// A view whose texts' references can be opened (the conversation's list): the text views anywhere inside it find it.
@MainActor
protocol OffersReferences: PlatformView {
    var references: ReferenceOffer? { get }
}

@MainActor
enum ReferenceText {
    /// `found` as its symbol and label on the accent's tint, like a prompt box's chip, but text: it wraps, and it's selected
    /// and searched as the words around it. A copy gives what the message has for it.
    static func run(_ found: MarkdownReference, font: PlatformFont, theme: Theme, room: CGFloat) -> NSAttributedString {
        let accent = theme.resolvedPlatformColor("color.accent.fg")
        let fill = accent.withAlphaComponent(theme.number("tint.opacity")).cgColor
        let mark = ReferenceMark(
            found.reference,
            fill: InlineCodeMark(fill: fill, radius: theme.corner(.s) * 0.75, room: room, font: font))
        let result = NSMutableAttributedString()
        if let image = found.reference.symbol(size: font.pointSize, color: accent) {
            // The room after it is the image's: a kern on an attachment's character isn't drawn.
            let size = CGSize(width: image.size.width + room, height: image.size.height)
            let symbol = NSTextAttachment()
            symbol.image = .drawn(size) { _ in image.draw(in: CGRect(origin: .zero, size: image.size)) }
            symbol.bounds = CGRect(origin: CGPoint(x: 0, y: (font.capHeight - size.height) / 2), size: size)
            result.append(NSAttributedString(attachment: symbol))
            // A line never ends between it and the label.
            result.append(NSAttributedString(string: "\u{2060}"))
            result.addAttribute(.pitonSymbol, value: true, range: NSRange(location: 0, length: result.length))
        }
        result.append(NSAttributedString(string: found.reference.label))
        result.addAttributes(
            [
                .font: font, .foregroundColor: accent, .pitonReference: mark, .pitonCopy: found.written, .link: link,
            ], range: NSRange(location: 0, length: result.length))
        return result
    }

    /// Makes the system treat its run as a link; the text view opens the reference instead (`TextKitView`).
    private static let link = URL(string: "piton-reference:")!

    static func reference(at index: Int, in text: NSAttributedString) -> Reference? {
        guard index >= 0, index < text.length else { return nil }
        return (text.attribute(.pitonReference, at: index, effectiveRange: nil) as? ReferenceMark)?.reference
    }
}

extension TextKitView {
    /// What opens its references: the closest view around it that offers to.
    var references: ReferenceOffer? {
        var view = superview
        while let current = view {
            if let list = current as? any OffersReferences { return list.references }
            view = current.superview
        }
        return nil
    }
}

#if os(macOS)
    extension NSTextView {
        /// The character under `point` (in this view): the one whose glyph it's inside, not just nearest to it.
        func character(under point: NSPoint) -> (index: Int, frame: CGRect)? {
            guard let window, let storage = textStorage, storage.length > 0 else { return nil }
            let index = characterIndexForInsertion(at: point)
            for candidate in [index, index - 1] where candidate >= 0 && candidate < storage.length {
                let rect = firstRect(forCharacterRange: NSRange(location: candidate, length: 1), actualRange: nil)
                let frame = convert(window.convertFromScreen(rect), from: nil).insetBy(dx: -1, dy: -2)
                if frame.contains(point) { return (candidate, frame) }
            }
            return nil
        }

        /// The reference `event` is over: what `find` says the character there is.
        func reference(under event: NSEvent, _ find: (Int, NSTextStorage) -> Reference?) -> HitReference? {
            guard let storage = textStorage, let found = character(under: convert(event.locationInWindow, from: nil)),
                let reference = find(found.index, storage)
            else { return nil }
            return HitReference(reference: reference, frame: found.frame)
        }

        /// A press on `pressed`, which `track` gives the text first, until the event that lets go of it: a drag from it
        /// selects, and a click opens it.
        func press(_ pressed: HitReference?, _ event: NSEvent, offer: ReferenceOffer?, track: () -> NSEvent?) {
            let release = track()
            guard let pressed, let offer, offer.canOpen(pressed.reference), event.clickCount == 1,
                event.modifierFlags.isDisjoint(with: [.shift, .control, .command]), selectedRange().length <= 1,
                let release, release.type == .leftMouseUp,
                pressed.frame.contains(convert(release.locationInWindow, from: nil))
            else { return }
            offer.open(pressed.reference)
        }
    }

    /// A reference under the pointer, and the frame of its character there.
    struct HitReference {
        let reference: Reference
        let frame: CGRect
    }

    /// The tooltip of the reference under the pointer in one text view: the window ends it once the pointer is off its
    /// frame (`WindowTooltip.ends(on:)`).
    @MainActor
    final class ReferenceTooltip {
        private var over: Reference?
        private var pending: Task<Void, Never>?

        /// It was clicked: what opens comes instead. Its tooltip shows again once the pointer has left it.
        func clicked() { pending?.cancel() }

        /// The pointer is over `hit` in `view`, or over none.
        func hover(_ hit: HitReference?, in view: NSView, offer: ReferenceOffer?) {
            guard hit?.reference != over else { return }
            over = hit?.reference
            pending?.cancel()
            guard let hit, let offer else { return }
            pending = Task { [weak view] in
                try? await Task.sleep(for: WindowTooltip.delay)
                guard !Task.isCancelled, let view, let anchor = windowSpaceFrame(of: hit.frame, in: view) else {
                    return
                }
                offer.actions()?.tooltip = WindowTooltip(text: hit.reference.tooltip, anchor: anchor)
            }
        }
    }
#endif
