import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A color value: its hex in a field saved on Return, and a swatch of it that opens the system's color picker:
/// presentation the system owns, opened by Piton's own swatch. On the Mac it's the shared color panel, placed beside the
/// window the swatch is in; on iOS the system's picker, presented the way it presents itself (with its own close
/// button). A translucent color shows over a checkerboard. While the picker changes the color, the field follows at
/// once and the value is saved once it rests, so dragging through colors doesn't write each one. An expression (`{color.info.fg}`) shows as
/// its text, and the swatch shows `resolved`: the color it comes to.
struct PitonColorWell: View {
    /// The value as the file writes it: `#RRGGBB`, `#RRGGBBAA`, or an expression.
    let value: String
    /// The color it comes to (`#RRGGBB(AA)`), for the swatch while `value` is an expression.
    let resolved: String?
    let save: (String) -> Void
    @State private var draft = ""
    /// A save waiting for the picker to rest.
    @State private var pending: Task<Void, Never>?
    #if os(macOS)
        @State private var panel = ColorPanelLink()
    #else
        @State private var picker = ColorPickerLink()
    #endif
    /// The swatch's frame in the window: where the Mac's panel goes beside.
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(\.settingControlPlace) private var place

    /// The field's width: a hex color's on a row, the page's on a setting's page.
    private var fieldWidth: CGFloat? {
        switch place {
        case .row: 128
        case .page: nil
        }
    }

    var body: some View {
        HStack(spacing: theme.space.s) {
            PitonTextField("#RRGGBB", text: $draft, mono: true)
                .frame(width: fieldWidth)
                .onSubmit(commit)
            Button(action: open) {
                ColorSwatch(color: (ThemeColor(hex: draft) ?? resolved.flatMap(ThemeColor.init(hex:))).map(Self.color))
            }
            .buttonStyle(.plain)
            .pitonTooltip("Choose Color")
            .accessibilityLabel("Choose Color")
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                frame = $0
            }
            #if os(macOS)
                // How far the swatch is out of its scroll view's sight (0 while in it): the panel it opened closes once
                // it's well out.
                .onGeometryChange(for: CGFloat.self) { geometry in
                    // Both in the swatch's own space: `bounds(of:)` is the scroll view's visible area converted to it.
                    guard let visible = geometry.bounds(of: .scrollView) else { return 0 }
                    let frame = CGRect(origin: .zero, size: geometry.size)
                    return max(visible.minY - frame.maxY, frame.minY - visible.maxY, 0) / max(frame.height, 1)
                } action: { rows in
                    if rows > 2 { panel.close { flush() } }
                }
            #endif
        }
        .onAppear { draft = value }
        .onChange(of: value) { _, new in draft = new }
        .onDisappear {
            #if os(macOS)
                panel.detach()
            #else
                picker.detach()
            #endif
        }
    }

    /// The color the picker opens on: the field's, else the one it comes to.
    private var picked: ThemeColor {
        ThemeColor(hex: draft) ?? resolved.flatMap(ThemeColor.init(hex:)) ?? ThemeColor(hex: "#000000")!
    }

    private func open() {
        #if os(macOS)
            panel.open(Self.platform(picked), beside: frame) { changed(Self.hex($0)) }
        #else
            picker.open(Self.platform(picked), change: { changed(Self.hex($0)) }, done: flush)
        #endif
    }

    /// The picker's color: shown at once, saved once it rests.
    private func changed(_ hex: String) {
        draft = hex
        pending?.cancel()
        pending = Task {
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            commit()
        }
    }

    /// Saves now what's waiting: the sheet closed.
    private func flush() {
        pending?.cancel()
        commit()
    }

    private func commit() {
        let text = draft.trimmingCharacters(in: .whitespaces)
        if !text.isEmpty, text != value { save(text) }
    }

    static func color(_ c: ThemeColor) -> Color {
        Color(.sRGB, red: c.red, green: c.green, blue: c.blue, opacity: c.alpha)
    }

    static func platform(_ c: ThemeColor) -> PlatformColor {
        #if os(macOS)
            NSColor(srgbRed: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
        #else
            UIColor(red: c.red, green: c.green, blue: c.blue, alpha: c.alpha)
        #endif
    }

    /// `#RRGGBB`, or `#RRGGBBAA` when it isn't opaque, in sRGB.
    static func hex(_ color: PlatformColor) -> String {
        var (r, g, b, a): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 1)
        #if os(macOS)
            let srgb = color.usingColorSpace(.sRGB) ?? color
            srgb.getRed(&r, green: &g, blue: &b, alpha: &a)
        #else
            color.getRed(&r, green: &g, blue: &b, alpha: &a)
        #endif
        let channel = { (v: CGFloat) in String(format: "%02X", Int((min(max(v, 0), 1) * 255).rounded())) }
        let rgb = "#" + channel(r) + channel(g) + channel(b)
        return a < 1 ? rgb + channel(a) : rgb
    }
}

/// A color's swatch: the color over a checkerboard (so a translucent one reads), in the control shape with the
/// hairline, a row action's size.
struct ColorSwatch: View {
    let color: Color?
    @Environment(\.theme) private var theme

    var body: some View {
        ZStack {
            Checkerboard(cell: PitonRowAction.size / 4).fill(theme.dim.opacity(0.35))
            if let color { Rectangle().fill(color) }
        }
        .frame(width: PitonRowAction.size, height: PitonRowAction.size)
        .clipShape(PitonShape(.s, in: theme))
        .overlay(PitonShape(.s, in: theme).stroke(theme.hairline, lineWidth: theme.borderWidth))
        .contentShape(Rectangle())
    }
}

/// Every other square of a grid of `cell`-point squares.
private struct Checkerboard: Shape {
    let cell: CGFloat

    func path(in rect: CGRect) -> Path {
        var path = Path()
        let columns = Int((rect.width / cell).rounded(.up))
        let rows = Int((rect.height / cell).rounded(.up))
        for row in 0..<rows {
            for column in 0..<columns where (row + column) % 2 == 0 {
                path.addRect(CGRect(x: CGFloat(column) * cell, y: CGFloat(row) * cell, width: cell, height: cell))
            }
        }
        return path
    }
}

#if os(macOS)
    /// The Mac's shared color panel, opened for one well: it reports the panel's color to that well until another well
    /// opens it or this one goes.
    @MainActor
    private final class ColorPanelLink: NSObject {
        private var change: ((NSColor) -> Void)?
        /// The well whose link the panel reports to now: another well opening it takes it over.
        private static weak var current: ColorPanelLink?

        /// Closes the panel when this well opened it: its swatch scrolled well out of sight, so the panel has nothing to
        /// point at (`closed` saves what's waiting).
        func close(closed: () -> Void) {
            guard Self.current === self, NSColorPanel.sharedColorPanelExists, NSColorPanel.shared.isVisible else {
                return
            }
            NSColorPanel.shared.orderOut(nil)
            detach()
            closed()
        }

        /// Opens the panel on `color`, beside the swatch at `swatch` (its frame in its window's SwiftUI space, top-left
        /// origin): to the right of the key window, level with the swatch, else to its left when the screen has no room.
        func open(_ color: NSColor, beside swatch: CGRect, change: @escaping (NSColor) -> Void) {
            self.change = change
            Self.current = self
            let panel = NSColorPanel.shared
            panel.showsAlpha = true
            panel.isContinuous = true
            // The target first: setting the color with this well as the target would report it straight back.
            panel.setTarget(nil)
            panel.color = color
            panel.setTarget(self)
            panel.setAction(#selector(changed(_:)))
            if let window = NSApp.keyWindow, let screen = window.screen ?? NSScreen.main {
                panel.setFrameOrigin(Self.origin(of: panel.frame.size, beside: window, swatch: swatch, on: screen))
            }
            panel.makeKeyAndOrderFront(nil)
        }

        private static func origin(
            of size: NSSize, beside window: NSWindow, swatch: CGRect, on screen: NSScreen
        ) -> NSPoint {
            let visible = screen.visibleFrame
            let gap: CGFloat = 8
            // SwiftUI's global space is the content view's, from its top; AppKit's is from the bottom. The content view
            // covers the title bar too when the window draws under it (Settings'), so this holds either way.
            let contentHeight = window.contentView?.frame.height ?? window.frame.height
            let swatchMiddle = window.convertPoint(toScreen: NSPoint(x: swatch.midX, y: contentHeight - swatch.midY)).y
            let right = window.frame.maxX + gap
            let x = right + size.width <= visible.maxX ? right : max(visible.minX, window.frame.minX - gap - size.width)
            let y = min(max(swatchMiddle - size.height / 2, visible.minY), visible.maxY - size.height)
            return NSPoint(x: x, y: y)
        }

        /// Stops reporting to this well: it's gone.
        func detach() {
            change = nil
            if Self.current === self {
                Self.current = nil
                if NSColorPanel.sharedColorPanelExists { NSColorPanel.shared.setTarget(nil) }
            }
        }

        @objc private func changed(_ panel: NSColorPanel) {
            change?(panel.color)
        }
    }
#else
    /// iOS's color picker, presented by the topmost view controller as it presents itself: its own close button, sized
    /// for the device. Reports each change, and `done` once it's closed (its button or a swipe down).
    @MainActor
    private final class ColorPickerLink: NSObject, UIColorPickerViewControllerDelegate {
        private var change: ((UIColor) -> Void)?
        private var done: (() -> Void)?
        private weak var presented: UIColorPickerViewController?

        func open(_ color: UIColor, change: @escaping (UIColor) -> Void, done: @escaping () -> Void) {
            guard presented == nil, let top = Self.top() else { return }
            self.change = change
            self.done = done
            let picker = UIColorPickerViewController()
            picker.supportsAlpha = true
            picker.selectedColor = color
            picker.delegate = self
            presented = picker
            top.present(picker, animated: true)
        }

        /// The well went: close its picker.
        func detach() {
            change = nil
            presented?.dismiss(animated: true)
        }

        func colorPickerViewController(
            _ picker: UIColorPickerViewController, didSelect color: UIColor, continuously: Bool
        ) {
            change?(color)
        }

        func colorPickerViewControllerDidFinish(_ picker: UIColorPickerViewController) {
            done?()
            done = nil
        }

        /// The view controller on top of the key window: what presents over everything shown.
        private static func top() -> UIViewController? {
            let window = UIApplication.shared.connectedScenes
                .compactMap { $0 as? UIWindowScene }
                .flatMap(\.windows)
                .first(where: \.isKeyWindow)
            var top = window?.rootViewController
            while let next = top?.presentedViewController { top = next }
            return top
        }
    }
#endif
