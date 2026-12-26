#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonKit
    @testable import PitonUI

    /// How a disabled button looks (`ButtonColors`).
    @MainActor
    struct ButtonTests {
        private static let roles: [Role] = [.accent, .success, .info, .warning, .danger, .quiet]
        private static let surfaced: [ButtonKind] = [.filled, .outline, .icon, .round]

        /// A color's components in `appearance`, opaque over `under`.
        private func rgb(_ color: Color, over under: [Double] = [0, 0, 0], _ appearance: Appearance) throws -> [Double]
        {
            let named = appearance == .dark ? NSAppearance(named: .darkAqua) : NSAppearance(named: .aqua)
            var resolved: NSColor?
            try #require(named).performAsCurrentDrawingAppearance { resolved = NSColor(color).usingColorSpace(.sRGB) }
            let found = try #require(resolved)
            let alpha = found.alphaComponent
            return zip([found.redComponent, found.greenComponent, found.blueComponent], under).map {
                $0 * alpha + $1 * (1 - alpha)
            }
        }

        private func contrast(_ a: [Double], _ b: [Double]) -> Double {
            func luminance(_ rgb: [Double]) -> Double {
                let linear = rgb.map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
                return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
            }
            let (high, low) = (max(luminance(a), luminance(b)), min(luminance(a), luminance(b)))
            return (high + 0.05) / (low + 0.05)
        }

        /// Faded as one, a filled button's text and fill met in the same murky color.
        @Test(arguments: [Appearance.dark, .light]) func aDisabledButtonsTextReadsOnItsSurface(_ appearance: Appearance)
            throws
        {
            let theme = Theme(Theme.builtIn, appearance: appearance)
            var looks = Self.surfaced.flatMap { kind in Self.roles.map { ButtonLook.standard(kind, $0, .m) } }
            looks += [.prompt(.icon, .send), .prompt(.label, .role(.warning)), .prompt(.floatingIcon, .neutral)]
            for look in looks {
                let colors = ButtonColors(look, enabled: false, theme: theme)
                let surface = try rgb(colors.fill, over: rgb(theme.base, appearance), appearance)
                let ratio = contrast(try rgb(colors.text, over: surface, appearance), surface)
                #expect(colors.opacity == 1 && ratio >= 3, "\(look): \(ratio)")
            }
        }

        @Test func aDisabledSurfaceIsNeutralWhateverItsRole() {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            for kind in Self.surfaced {
                let all = Self.roles.map { ButtonColors(.standard(kind, $0, .m), enabled: false, theme: theme) }
                #expect(Set(all.map(\.text)) == [theme.dim])
                #expect(Set(all.map(\.fill)).count == 1 && Set(all.map(\.border)).count == 1)
            }
        }

        /// With no surface, there's nothing for the text to sink into, and neutral wouldn't show on a quiet button.
        @Test func aBareButtonKeepsItsColorAndFades() {
            let theme = Theme(Theme.builtIn, appearance: .dark)
            for kind in [ButtonKind.ghost, .glyph, .bare, .hover] {
                for role in Self.roles {
                    let enabled = ButtonColors(.standard(kind, role, .m), enabled: true, theme: theme)
                    let disabled = ButtonColors(.standard(kind, role, .m), enabled: false, theme: theme)
                    #expect(disabled.text == enabled.text)
                    #expect(enabled.opacity == 1 && disabled.opacity == theme.control.disabled)
                }
            }
        }
    }
#endif
