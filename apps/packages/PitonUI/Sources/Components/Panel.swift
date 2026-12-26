import PitonKit
import SwiftUI

/// How the window shows a panel: over it (Mac, iPad), or as a sheet's content (iPhone), where the sheet dims and closes
/// it.
enum PanelPresentation {
    case floating
    case sheet

    /// The device's.
    @MainActor static var current: PanelPresentation {
        switch ClientDevice.current {
        case .mac, .ipad: .floating
        case .iphone: .sheet
        }
    }
}

/// What a panel is drawn on.
enum PanelSurface {
    /// The main area's canvas (`GridBackground`): a screen shown in a panel, such as a chat, reads as it does in the
    /// window.
    case canvas
    /// The overlay's surface color: a dialog, such as the memory editor.
    case overlay
}

/// A panel over the whole window: the theme's scrim behind it (a click there calls `close`), centered a little above the
/// middle at the size `size` gives for the window's area, on its `surface`, with the theme's corners (everything in it
/// clipped to them), a hairline edge, and a soft shadow. Its content keeps `panel.padding` from the edges itself. It
/// doesn't join the modal stack: its presenter does (`.modalDismissal`), as every modal does.
struct PitonPanel<Content: View>: View {
    let surface: PanelSurface
    let size: (CGSize) -> CGSize
    let close: () -> Void
    @ViewBuilder var content: (CGSize) -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        GeometryReader { area in
            ZStack {
                theme.scrim
                    .ignoresSafeArea()
                    .onTapGesture(perform: close)
                    .accessibilityHidden(true)
                let size = size(area.size)
                let shape = PitonShape(.m, in: theme)
                content(size)
                    .frame(width: size.width, height: size.height)
                    .background {
                        switch surface {
                        case .canvas: GridBackground()
                        case .overlay: theme.color("overlay.background")
                        }
                    }
                    .clipShape(shape)
                    .overlay(shape.strokeBorder(theme.hairline, lineWidth: theme.borderWidth))
                    .shadow(color: .black.opacity(0.3), radius: 30, y: 10)
                    .offset(y: -area.size.height * 0.02)
            }
            .frame(width: area.size.width, height: area.size.height)
        }
    }
}

/// A panel's title row: its content inside the panel's padding, and a hairline under it across the whole panel. `inset`
/// lines its sides up with what's under it instead, where that isn't at the panel's padding (a list to the edges).
struct PitonPanelHeader<Content: View>: View {
    var inset: CGFloat?
    @ViewBuilder var content: () -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        let padding = inset ?? theme.length("panel.padding")
        VStack(spacing: 0) {
            HStack(spacing: theme.space.s) { content() }
                .padding(.horizontal, padding)
                .padding(.vertical, theme.space.m)
            PitonDivider()
        }
    }
}
