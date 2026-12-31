import SwiftUI

/// How a button is drawn.
enum ButtonKind: Equatable {
    /// The role's fill, its on-fill text: the one primary action in a place.
    case filled
    /// The role's color as text and outline on a raised surface.
    case outline
    /// The role's color as text only: secondary actions in a toolbar or a footer.
    case ghost
    /// A square with a symbol, outlined: the image viewer's arrows.
    case icon
    /// A bare symbol in the role's color (a header's menu): its hit area is an icon button's square with the symbol
    /// centered, the same room on all four sides. At a row's trailing end, `glyphEdge()` lets that room reach past the
    /// row's edge, so the symbol lines up with what's under it.
    case glyph
    /// The label as it is, in the role's color, with no room, font, or surface of its own: a symbol in a line of text
    /// (a banner's Dismiss), or one whose place sizes it (a stepper's −, a row action).
    case bare
    /// A bare label with a fill under the pointer; a quiet one's text brightens there too.
    case hover
    /// A small symbol on a raised circle, over a picture.
    case round
}

enum ButtonSize: Equatable {
    case s, m
}

/// The shape of a button in a prompt box's row: all one height (`PromptControlsLayout`), with the same corners.
enum PromptButtonShape: Equatable {
    /// Text with an optional symbol: a select, a button with a label.
    case label
    /// A symbol in a square: +, Send, Stop.
    case icon
    /// A symbol in a square off the box, over the conversation (Scroll to Bottom): on the box's own surface and outline
    /// (`prompt.border.color`), so it reads as the box's and not the conversation's.
    case floatingIcon
    /// A symbol `width` wide, one side of a split button (Steer), which draws the surface under both.
    case side(width: CGFloat)
}

/// What a prompt box's button says by its color.
enum PromptButtonTone: Equatable {
    /// Neutral and muted (`prompt.control.background`, `.text`): most of them.
    case neutral
    /// A role's color for its text (Stop's danger, Host's warning).
    case role(Role)
    /// The accent fill, its on-fill symbol: Send and Steer.
    case send
}

/// Everything that sets a button's look.
enum ButtonLook: Equatable {
    case standard(ButtonKind, Role, ButtonSize)
    case prompt(PromptButtonShape, PromptButtonTone)
}

/// Piton's button, the only one: every button that draws itself uses it, all from the theme, and `ButtonColors` says how
/// each looks enabled and disabled. Use it as a button style: `.buttonStyle(PitonButton(.filled))`,
/// `.buttonStyle(PitonButton(.outline, role: .danger))`; in a prompt box's row, `.buttonStyle(PitonButton(prompt: .icon))`.
struct PitonButton: ButtonStyle {
    let look: ButtonLook

    init(_ kind: ButtonKind = .outline, role: Role = .accent, size: ButtonSize = .m) {
        look = .standard(kind, role, size)
    }

    init(prompt shape: PromptButtonShape, tone: PromptButtonTone = .neutral) {
        look = .prompt(shape, tone)
    }

    func makeBody(configuration: Configuration) -> some View {
        switch look {
        case .standard(let kind, let role, let size):
            StandardButton(configuration: configuration, kind: kind, role: role, size: size)
        case .prompt(let shape, let tone):
            PromptButton(configuration: configuration, shape: shape, tone: tone)
        }
    }
}

private struct StandardButton: View {
    let configuration: ButtonStyleConfiguration
    let kind: ButtonKind
    let role: Role
    let size: ButtonSize
    @State private var hovering = false
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        let colors = ButtonColors(.standard(kind, role, size), enabled: isEnabled, theme: theme)
        let control = theme.control
        switch kind {
        case .filled, .outline:
            pressedDown(text(colors).pitonShape(.s, fill: colors.fill, border: colors.border))
        case .icon:
            pressedDown(
                configuration.label
                    .labelStyle(.iconOnly)
                    .font(.system(size: control.iconGlyph * scale, weight: control.iconWeight))
                    .foregroundStyle(colors.text)
                    .frame(width: control.iconSize * scale, height: control.iconSize * scale)
                    .pitonShape(.s, fill: colors.fill, border: colors.border))
        case .ghost:
            dimmed(text(colors), colors).contentShape(PitonShape(.s, in: theme))
        case .glyph:
            // The whole frame, not the symbol's shape: the room around it is what makes it easy to hit.
            dimmed(
                configuration.label
                    .labelStyle(.iconOnly)
                    .foregroundStyle(colors.text)
                    .frame(width: control.iconSize, height: control.iconSize)
                    .contentShape(Rectangle()), colors)
        case .bare:
            dimmed(configuration.label.foregroundStyle(colors.text).contentShape(Rectangle()), colors)
        case .hover:
            dimmed(
                configuration.label
                    .foregroundStyle(hovered && role == .quiet ? theme.text : colors.text)
                    .background(
                        hovered ? theme.color("row.hover.background") : .clear, in: PitonShape(.s, in: theme)
                    )
                    .contentShape(Rectangle()), colors
            )
            #if os(macOS)
                .onHover { hovering = $0 }
            #endif
        case .round:
            dimmed(
                configuration.label
                    .labelStyle(.iconOnly)
                    .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .bold))
                    .foregroundStyle(colors.text)
                    .frame(width: 18, height: 18)
                    .background(colors.fill, in: Circle())
                    .contentShape(Circle()), colors)
        }
    }

    private var hovered: Bool { hovering && isEnabled }

    /// A solid button keeps its colors under a press and moves down a point, back up when let go.
    private func pressedDown(_ button: some View) -> some View {
        button
            .offset(y: isEnabled && configuration.isPressed ? 1 : 0)
            .animation(.easeOut(duration: 0.06), value: configuration.isPressed)
            .contentShape(PitonShape(.s, in: theme))
    }

    /// Nothing solid to move, so a press dims it.
    private func dimmed(_ button: some View, _ colors: ButtonColors) -> some View {
        button.opacity(isEnabled && configuration.isPressed ? theme.control.pressed : colors.opacity)
    }

    private func text(_ colors: ButtonColors) -> some View {
        configuration.label
            .font(theme.typography.data(size == .s ? .label : .caption))
            .tracking(theme.control.tracking)
            .textCase(.uppercase)
            .lineLimit(1)
            .foregroundStyle(colors.text)
            .padding(.horizontal, paddingH)
            .padding(.vertical, paddingV)
    }

    private var scale: CGFloat { size == .s ? 0.75 : 1 }

    private var paddingH: CGFloat {
        size == .s ? theme.length("control.small.padding.horizontal") : theme.control.paddingH
    }

    private var paddingV: CGFloat {
        size == .s ? theme.length("control.small.padding.vertical") : theme.control.paddingV
    }
}

private struct PromptButton: View {
    let configuration: ButtonStyleConfiguration
    let shape: PromptButtonShape
    let tone: PromptButtonTone
    @State private var hovering = false
    @Environment(\.theme) private var theme
    @Environment(\.promptControlsLayout) private var layout
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        let colors = ButtonColors(.prompt(shape, tone), enabled: isEnabled, theme: theme)
        let height = layout.height(theme)
        sized(height)
            .font(theme.typography.content(.footnote))
            .lineLimit(1)
            .foregroundStyle(colors.text)
            .background { surface(colors) }
            .contentShape(PitonShape(.s, in: theme))
            .opacity(isEnabled && configuration.isPressed ? theme.control.pressed : colors.opacity)
            #if os(macOS)
                .onHover { hovering = $0 }
            #endif
    }

    @ViewBuilder private func sized(_ height: CGFloat) -> some View {
        switch shape {
        case .label:
            configuration.label
                .labelStyle(.titleAndIcon)
                .padding(.horizontal, layout.labelPadding(theme))
                .frame(minWidth: height, minHeight: height, maxHeight: height)
        case .icon, .floatingIcon:
            configuration.label
                .labelStyle(.iconOnly)
                .frame(minWidth: height, minHeight: height, maxHeight: height)
        case .side(let width):
            configuration.label
                .labelStyle(.iconOnly)
                .frame(width: width, height: height)
        }
    }

    @ViewBuilder private func surface(_ colors: ButtonColors) -> some View {
        let outline = PitonShape(.s, in: theme)
        // Hovered: the muted layer twice over.
        if hovered { outline.fill(theme.color("prompt.control.background")) }
        switch shape {
        case .label, .icon, .floatingIcon:
            outline.fill(colors.fill)
            // Inside the edge, as every surface's (`pitonShape`): over the conversation, a centered line showed it through.
            outline.strokeBorder(colors.border, lineWidth: theme.borderWidth)
        case .side: EmptyView()
        }
    }

    private var hovered: Bool {
        guard hovering, isEnabled else { return false }
        return switch tone {
        case .neutral, .role: true
        case .send: false
        }
    }
}

extension View {
    /// A `.glyph` button at a row's or a card's edge: its hit room past the symbol reaches beyond `edges` (into a card's
    /// padding, or past a row's end), so the symbol, not its hit area, lines up with what's around it, and the room adds
    /// no space. The room stays the same on every side.
    ///
    /// `glyph` is the symbol's size when it isn't the theme's icon glyph (`control.icon.glyph`): the room is what's left
    /// of the square around it.
    func glyphEdge(_ edges: Edge.Set = .trailing, glyph: CGFloat? = nil) -> some View {
        modifier(GlyphEdge(edges: edges, glyph: glyph))
    }
}

private struct GlyphEdge: ViewModifier {
    let edges: Edge.Set
    let glyph: CGFloat?
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content.padding(edges, -(theme.control.iconSize - (glyph ?? theme.control.iconGlyph)) / 2)
    }
}
