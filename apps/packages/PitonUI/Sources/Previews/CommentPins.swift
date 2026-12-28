import PitonKit
import SwiftUI

/// What lies over the shown page: the outline of the part being chosen or written about, and the comments' pins.
struct CommentPins: View {
    let model: PreviewPanelModel
    @Environment(\.theme) private var theme

    /// Where each pin goes: its part's corner, beside the pins of earlier comments that have the same one.
    static func corners(_ places: [Int: CGRect]) -> [Int: CGPoint] {
        var corners: [Int: CGPoint] = [:]
        for (number, place) in places.sorted(by: { $0.key < $1.key }) {
            var corner = place.origin
            while corners.values.contains(where: {
                abs($0.x - corner.x) < PitonPin.size / 2 && abs($0.y - corner.y) < PitonPin.size / 2
            }) {
                corner.x += PitonPin.size + 2
            }
            corners[number] = corner
        }
        return corners
    }

    /// Whether the comment being written has no pin of its own yet.
    private var writingIsUnlisted: Bool {
        guard let number = model.commenting.writing?.number else { return true }
        return model.pins[number] == nil
    }

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.clear
            if let part = model.commenting.outlined, part.frame.width > 0 {
                Rectangle()
                    .strokeBorder(theme.accent.fg, lineWidth: 2)
                    .background(theme.accent.fg.opacity(0.08))
                    .frame(width: part.frame.width, height: part.frame.height)
                    .offset(x: part.frame.minX, y: part.frame.minY)
                    .allowsHitTesting(false)
            }
            let corners = Self.corners(model.pins)
            ForEach(model.panel.comments?.onPage ?? []) { comment in
                if let corner = corners[comment.number] {
                    Button {
                        Task { await model.select(comment) }
                    } label: {
                        PitonPin(
                            number: comment.number, form: PitonPin.Form(comment),
                            selected: model.selected == comment.number)
                    }
                    .buttonStyle(.plain)
                    .focusable(false)
                    .modifier(PinPlace(corner: corner))
                    .accessibilityLabel("Comment \(comment.number): \(comment.text)")
                }
            }
            if let part = model.commenting.writing?.part, writingIsUnlisted {
                PitonPin(number: nil, selected: true)
                    .modifier(PinPlace(corner: part.frame.origin))
                    .allowsHitTesting(false)
            }
        }
    }
}

extension PitonPin.Form {
    /// Filled until it's sent, on the page and in the list.
    init(_ comment: PreviewComment) { self = comment.isDraft ? .filled : .outlined }
}

/// Over its part's corner, never cut off by the page's top or leading edge, a selected one's ring included.
private struct PinPlace: ViewModifier {
    let corner: CGPoint

    func body(content: Content) -> some View {
        let half = PitonPin.size / 2
        content.offset(x: max(corner.x - half, 5), y: max(corner.y - half, 5))
    }
}
