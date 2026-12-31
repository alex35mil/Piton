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

/// The top of a tile the next one covers: a tile without an outline, as any, with no bottom edge. It never reaches into the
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
                        if hasFocus { shape.strokeBorder(theme.accent.fg, lineWidth: theme.borderWidth) }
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

/// The end of a covered tile, in the row of the tile over it: from the gap above the row down behind its top corners, with a
/// thin line of the canvas around that tile, which sets the two apart.
private struct CoveredTileEnd: View {
    let selected: Bool
    /// Whether the tile over it is the selected one, whose leading corners are square.
    let underSelected: Bool
    let gap: CGFloat
    @Environment(\.theme) private var theme
    @Environment(\.tileHasFocus) private var hasFocus

    /// How wide the line of the canvas is.
    private static let line: CGFloat = 2

    var body: some View {
        let over = underSelected ? PitonShape(.l, in: theme).squaredLeading() : PitonShape(.l, in: theme)
        ZStack(alignment: .leading) {
            CoveredTileLook.fill(selected: selected, theme)
            if hasFocus {
                HStack {
                    theme.accent.fg.frame(width: theme.borderWidth)
                    Spacer(minLength: 0)
                    theme.accent.fg.frame(width: theme.borderWidth)
                }
            }
            if selected { CoveredTileLook.bar(theme) }
            over.fill(theme.base)
                .padding(.horizontal, -Self.line)
                .padding(.top, gap - Self.line)
                // Its lower corners are out of sight.
                .padding(.bottom, -2 * theme.corner(.l))
        }
        .frame(height: gap + theme.corner(.l))
        .clipped()
        .offset(y: -gap)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// What a covered tile's top and its end share.
@MainActor
private enum CoveredTileLook {
    static func fill(selected: Bool, _ theme: Theme) -> Color {
        theme.color(selected ? "tile.selected.background" : "tile.background")
    }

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

    /// Draws the end of the covered tile above behind this one, `gap` below it. `selected` and `focused` are that one's, and
    /// `underSelected` whether this one is selected.
    func coveredTileEnd(selected: Bool, focused: Bool, underSelected: Bool, gap: CGFloat) -> some View {
        background(alignment: .top) {
            CoveredTileEnd(selected: selected, underSelected: underSelected, gap: gap).tileFocus(focused)
        }
    }
}
