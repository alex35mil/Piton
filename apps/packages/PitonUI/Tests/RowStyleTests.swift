#if os(macOS)
    import AppKit
    import PitonKit
    import Testing

    @testable import PitonUI

    /// The conversation rows set their layers' colors from their style's (`.cgColor`), whatever appearance is current
    /// at that moment: on iOS, a redraw after a background snapshot runs under the snapshot's. So each color is the
    /// style's palette's, whichever appearance is current when it's read.
    @MainActor
    struct RowStyleTests {
        private func style(_ appearance: Appearance) -> RowStyle {
            let theme = Theme(Theme.builtIn, appearance: appearance)
            return RowStyle(theme: theme, typography: theme.typography)
        }

        /// Each color a row's layer takes, with the palette key it comes from.
        private func colors(_ style: RowStyle) -> [(String, NSColor)] {
            [
                ("color.text.primary", style.text), ("color.text.secondary", style.secondary),
                ("color.text.tertiary", style.dim), ("color.accent.fg", style.accent),
                ("color.accent.on-fill", style.onAccent), ("color.surface.raised", style.raised),
                ("color.surface.base", style.base), ("color.border", style.hairline),
                ("queued.paused.color", style.queuedPaused), ("queued.border.color", style.queuedBorder),
                ("color.success.fg", style.color(.success)), ("color.info.fg", style.color(.info)),
                ("color.warning.fg", style.color(.warning)), ("color.danger.fg", style.color(.danger)),
            ]
        }

        private func components(_ color: CGColor) -> [CGFloat] {
            let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
            let converted = color.converted(to: srgb, intent: .defaultIntent, options: nil) ?? color
            return (converted.components ?? []).map { ($0 * 255).rounded() }
        }

        @Test(arguments: [(Appearance.dark, NSAppearance.Name.aqua), (.light, .darkAqua)])
        func layerColorsArePalettesUnderAnyCurrentAppearance(palette: Appearance, current: NSAppearance.Name) throws {
            let other = self.style(palette == .dark ? .light : .dark)
            let style = self.style(palette)
            #expect(style.theme.palette.appearance == palette)
            #expect(
                style.theme.resolvedColor("color.surface.raised") != other.theme.resolvedColor("color.surface.raised"),
                "the two palettes differ, or the check proves nothing")
            let appearance = try #require(NSAppearance(named: current))
            for (key, color) in colors(style) {
                var frozen: CGColor?
                appearance.performAsCurrentDrawingAppearance { frozen = color.cgColor }
                let drawn = try #require(frozen)
                #expect(
                    components(drawn) == components(style.theme.resolvedColor(key)),
                    "\(key) is the \(palette) palette's under \(current.rawValue)")
            }
        }
    }
#endif
