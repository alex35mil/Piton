import SwiftUI

/// How a tile stands out from the ones around it.
enum TileEmphasis: Equatable {
    case plain
    /// A container holding other tiles (a parent's card in the session list): a deeper fill.
    case nested
    /// The selected one: a stronger fill, square leading corners, and the accent bar down its whole leading edge.
    case selected
}

/// A tile: content on a solid surface in the theme's panel shape, without an outline: the session list's cards and the
/// session's widgets. The selected one gets a stronger fill, square leading corners in every corner style, and a
/// straight bar the tile's full height at its leading edge, its only accent. The one the keys are on has a thin accent outline
/// (`tileFocus`), selected or not. Nothing lightens under the pointer: a
/// clickable tile turns the Mac's pointer into a hand instead (`clickable`). Tokens: `tile.background`,
/// `tile.nested.background`, `tile.selected.background`, `tile.selected.indicator.color`, `.width`. Applied as
/// `.pitonTile(...)`. The conversation's cards, whose outlines carry a role, stay `PitonCard`.
struct PitonTile: ViewModifier {
    var emphasis: TileEmphasis
    var clickable: Bool
    @Environment(\.theme) private var theme
    @Environment(\.tileHasFocus) private var hasFocus

    func body(content: Content) -> some View {
        let shape = shape
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(background))
            .overlay(alignment: .leading) {
                switch emphasis {
                case .selected:
                    Rectangle()
                        .fill(theme.color("tile.selected.indicator.color"))
                        .frame(width: theme.length("tile.selected.indicator.width"))
                case .plain, .nested:
                    EmptyView()
                }
            }
            .overlay {
                if hasFocus {
                    shape.strokeBorder(theme.accent.fg, lineWidth: theme.borderWidth)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            .contentShape(shape)
            .pointingCursor(clickable)
    }

    private var shape: PitonShape {
        let shape = PitonShape(.l, in: theme)
        return switch emphasis {
        case .selected: shape.squaredLeading()
        case .plain, .nested: shape
        }
    }

    private var background: Color {
        switch emphasis {
        case .selected: theme.color("tile.selected.background")
        case .nested: theme.color("tile.nested.background")
        case .plain: theme.color("tile.background")
        }
    }
}

/// The top of a tile the next one covers: a step deeper than a tile, outlined, with no bottom edge. It never reaches into the
/// next row, since a native list clips and orders its rows itself: that row draws the end of this one behind its own tile's
/// corners (`coveredTileEnd`). Applied as `.pitonCoveredTile(...)`.
struct PitonCoveredTile: ViewModifier {
    let selected: Bool
    @Environment(\.theme) private var theme
    @Environment(\.tileHasFocus) private var hasFocus

    func body(content: Content) -> some View {
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .background {
                Color.clear.overlay {
                    let shape = selected ? PitonShape(.l, in: theme).squaredLeading() : PitonShape(.l, in: theme)
                    ZStack(alignment: .leading) {
                        shape.fill(CoveredTileLook.fill(selected: selected, theme))
                        shape.strokeBorder(
                            CoveredTileLook.border(hasFocus: hasFocus, theme), lineWidth: theme.borderWidth)
                        if selected { CoveredTileLook.bar(theme) }
                    }
                    // Its lower corners are out of sight.
                    .padding(.bottom, -2 * theme.corner(.l) - theme.borderWidth)
                }
                .clipped()
            }
            .contentShape(Rectangle())
            .pointingCursor(true)
    }
}

/// The end of a covered tile, in the row of the tile over it: from the gap above the row down behind its top corners.
private struct CoveredTileEnd: View {
    let selected: Bool
    let gap: CGFloat
    @Environment(\.theme) private var theme
    @Environment(\.tileHasFocus) private var hasFocus

    var body: some View {
        let border = CoveredTileLook.border(hasFocus: hasFocus, theme)
        ZStack(alignment: .leading) {
            CoveredTileLook.fill(selected: selected, theme)
            HStack {
                border.frame(width: theme.borderWidth)
                Spacer(minLength: 0)
                border.frame(width: theme.borderWidth)
            }
            if selected { CoveredTileLook.bar(theme) }
        }
        .frame(height: gap + theme.corner(.l))
        .offset(y: -gap)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// What a covered tile's top and its end share.
@MainActor
private enum CoveredTileLook {
    static func fill(selected: Bool, _ theme: Theme) -> Color {
        theme.color(selected ? "tile.selected.background" : "tile.nested.background")
    }

    static func border(hasFocus: Bool, _ theme: Theme) -> Color { hasFocus ? theme.accent.fg : theme.hairline }

    static func bar(_ theme: Theme) -> some View {
        Rectangle()
            .fill(theme.color("tile.selected.indicator.color"))
            .frame(width: theme.length("tile.selected.indicator.width"))
    }
}

extension EnvironmentValues {
    /// Whether the keys are on the tile here.
    @Entry fileprivate var tileHasFocus = false
}

extension View {
    /// Outlines the tile in this while the keys are on it: apart from its being selected.
    func tileFocus(_ has: Bool) -> some View { environment(\.tileHasFocus, has) }

    /// This content as the top of a tile the next one covers (`PitonCoveredTile`).
    func pitonCoveredTile(selected: Bool) -> some View { modifier(PitonCoveredTile(selected: selected)) }

    /// This content as a tile (`PitonTile`); `clickable` turns the Mac's pointer into a hand over it.
    func pitonTile(_ emphasis: TileEmphasis = .plain, clickable: Bool = false) -> some View {
        modifier(PitonTile(emphasis: emphasis, clickable: clickable))
    }

    /// Draws the end of the covered tile above behind this one, `gap` below it. `focused`: whether the keys are on that one.
    func coveredTileEnd(selected: Bool, focused: Bool, gap: CGFloat) -> some View {
        background(alignment: .top) { CoveredTileEnd(selected: selected, gap: gap).tileFocus(focused) }
    }
}
