import SwiftUI

extension Transaction {
    /// Whether the Review Panel is coming beside the conversation or over it, or going.
    @Entry var slidesPanel = false
}

/// The Review Panel comes in from the right and goes there again, while the conversation it's beside moves over for it and
/// back.
@MainActor
enum PanelSlide {
    /// Makes `change`, which shows or hides the panel, with the slide; at once where the user reduces motion.
    static func run(_ change: () -> Void) {
        var slide = Transaction(
            animation: ScrollGlider.systemReducesMotion() ? nil : .easeInOut(duration: 0.3))
        slide.slidesPanel = true
        withTransaction(slide, change)
    }
}

extension View {
    /// What the slide moves is laid out in its new place at once, and only drawn on the way there (`slides(at:)`): a
    /// conversation laid out again at every step would be too much work.
    func laidOutBeforeSliding() -> some View {
        transaction { if $0.slidesPanel { $0.animation = nil } }
    }

    /// Draws this, already `leading` in from the detail's edge, on its way there from where it was.
    func slides(at leading: CGFloat) -> some View {
        // Only the panel's slide: a sidebar opening moves it at every step already.
        transaction(
            { if !$0.slidesPanel { $0.animation = nil } },
            body: { $0.modifier(Slide(drawn: leading, place: leading)) })
    }
}

private struct Slide: ViewModifier, Animatable {
    /// Where it's drawn: on the way from the old place to the new while the slide runs.
    var drawn: CGFloat
    /// Where it's laid out.
    let place: CGFloat

    nonisolated var animatableData: CGFloat {
        get { drawn }
        set { drawn = newValue }
    }

    func body(content: Content) -> some View { content.offset(x: drawn - place) }
}
