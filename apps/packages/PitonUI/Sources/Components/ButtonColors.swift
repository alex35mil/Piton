import SwiftUI

/// A button's colors, by its look and whether it's enabled: the one place that says how a disabled button looks.
///
/// Disabled, a button with a surface is neutral whatever its role: tertiary text on a muted or raised fill. Fading it
/// instead would blend its text and its fill into the same murky color. A button without one keeps its color and fades:
/// nothing is behind its text, and the tertiary color alone is too close to a quiet button's own to say "disabled".
struct ButtonColors {
    let text: Color
    let fill: Color
    let border: Color
    /// The whole button's, at rest: under 1 only for a disabled one without a surface.
    let opacity: Double

    init(_ look: ButtonLook, enabled: Bool, theme: Theme) {
        switch look {
        case .standard(let kind, let role, _): self.init(kind, role: role, enabled: enabled, theme: theme)
        case .prompt(let shape, let tone): self.init(shape, tone: tone, enabled: enabled, theme: theme)
        }
    }

    private init(_ kind: ButtonKind, role: Role, enabled: Bool, theme: Theme) {
        let colors = role.colors(theme)
        switch kind {
        case .filled:
            self = enabled ? Self(text: colors.onFill, fill: colors.fill) : .mutedSurface(theme)
        case .outline:
            self =
                enabled
                ? Self(text: colors.fg, fill: theme.raised, border: colors.fg.opacity(0.7)) : .raisedSurface(theme)
        case .icon:
            self =
                enabled
                ? Self(text: colors.fg, fill: theme.raised, border: colors.fg.opacity(0.6)) : .raisedSurface(theme)
        case .round:
            self = enabled ? Self(text: theme.text, fill: theme.raised) : .raisedSurface(theme)
        case .ghost, .glyph, .bare, .hover:
            self = Self(text: colors.fg, opacity: enabled ? 1 : theme.control.disabled)
        }
    }

    private init(_ shape: PromptButtonShape, tone: PromptButtonTone, enabled: Bool, theme: Theme) {
        let surface: ButtonColors =
            switch (enabled, tone) {
            case (false, _): .mutedSurface(theme)
            case (true, .send): Self(text: theme.accent.onFill, fill: theme.accent.fill)
            case (true, .role(let role)): Self(text: role.colors(theme).fg, fill: Self.muted(theme))
            case (true, .neutral): Self(text: theme.color("prompt.control.text"), fill: Self.muted(theme))
            }
        switch shape {
        case .label, .icon: self = surface
        // Off the box, so on the box's own surface.
        case .floatingIcon:
            self = Self(text: surface.text, fill: theme.raised, border: theme.color("prompt.border.color"))
        // The split button draws the surface, under both its sides.
        case .side: self = Self(text: surface.text)
        }
    }

    private init(text: Color, fill: Color = .clear, border: Color = .clear, opacity: Double = 1) {
        self.text = text
        self.fill = fill
        self.border = border
        self.opacity = opacity
    }

    private static func mutedSurface(_ theme: Theme) -> Self { Self(text: theme.dim, fill: muted(theme)) }

    private static func raisedSurface(_ theme: Theme) -> Self {
        Self(text: theme.dim, fill: theme.raised, border: theme.hairline)
    }

    private static func muted(_ theme: Theme) -> Color { theme.color("prompt.control.background") }
}
