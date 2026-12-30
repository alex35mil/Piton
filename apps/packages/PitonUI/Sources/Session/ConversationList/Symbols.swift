import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A role's symbol as an image, tinted: what a banner shows before its message.
@MainActor
func roleSymbol(_ role: Role, size: CGFloat, color: PlatformColor) -> PlatformImage? {
    symbolImage(role.symbol, size: size, color: color)
}

/// A system symbol at `size` points and `weight` in `color`: made once, then kept (a row draws the same few symbols
/// over and over, and making one costs more than drawing it).
@MainActor
func symbolImage(_ name: String, size: CGFloat, color: PlatformColor, weight: SymbolWeight = .regular)
    -> PlatformImage?
{
    let key = SymbolKey(name: name, size: size, color: color, weight: weight)
    if let kept = SymbolKey.made[key] { return kept }
    let made = makeSymbolImage(name, size: size, color: color, weight: weight)
    // A theme change brings new colors: the kept symbols start again past a bound, rather than growing for good.
    if SymbolKey.made.count > 512 { SymbolKey.made = [:] }
    SymbolKey.made[key] = made
    return made
}

/// The agent's robot as an image, `size` points on its side.
@MainActor
func robotImage(size: CGFloat, color: PlatformColor) -> PlatformImage {
    .drawn(CGSize(width: size, height: size)) { context in
        context.addPath(RobotShape.cgPath(side: size))
        context.setFillColor(color.cgColor)
        context.fillPath(using: .evenOdd)
    }
}

extension PlatformImage {
    /// An image `draw` makes, from its top-left corner, sharp at any scale.
    static func drawn(_ size: CGSize, _ draw: @escaping (CGContext) -> Void) -> PlatformImage {
        #if os(macOS)
            NSImage(size: size, flipped: true) { _ in
                guard let context = NSGraphicsContext.current?.cgContext else { return false }
                draw(context)
                return true
            }
        #else
            UIGraphicsImageRenderer(size: size).image { draw($0.cgContext) }
        #endif
    }
}

/// What a symbol image is made from.
private struct SymbolKey: Hashable {
    let name: String
    let size: CGFloat
    let color: PlatformColor
    let weight: SymbolWeight

    @MainActor static var made: [SymbolKey: PlatformImage?] = [:]
}

@MainActor
private func makeSymbolImage(_ name: String, size: CGFloat, color: PlatformColor, weight: SymbolWeight)
    -> PlatformImage?
{
    #if os(macOS)
        // Medium scale, as SwiftUI's `Image(systemName:)` draws at a font size.
        let config = NSImage.SymbolConfiguration(pointSize: size, weight: weight.platform, scale: .medium)
            .applying(NSImage.SymbolConfiguration(paletteColors: [color]))
        return NSImage(systemSymbolName: name, accessibilityDescription: nil)?.withSymbolConfiguration(config)
    #else
        let config = UIImage.SymbolConfiguration(pointSize: size, weight: weight.platform, scale: .medium)
        return UIImage(systemName: name, withConfiguration: config)?.withTintColor(
            color, renderingMode: .alwaysOriginal)
    #endif
}

/// A symbol's stroke weight, as the SwiftUI views set it.
enum SymbolWeight {
    case regular, semibold

    #if os(macOS)
        var platform: NSFont.Weight {
            switch self {
            case .regular: .regular
            case .semibold: .semibold
            }
        }
    #else
        var platform: UIImage.SymbolWeight {
            switch self {
            case .regular: .regular
            case .semibold: .semibold
            }
        }
    #endif
}

extension RobotShape {
    /// The robot's path at `side` points, for a layer.
    static func cgPath(side: CGFloat) -> CGPath {
        RobotShape().path(in: CGRect(x: 0, y: 0, width: side, height: side)).cgPath
    }
}
