import PitonKit
import SwiftUI

@testable import PitonUI

/// Which device's room a screen is drawn in.
enum ScreenLayout: String, CaseIterable, Sendable {
    case mac
    /// A phone's width: the Mac build of the screen, in a compact size class.
    case phone

    /// The device the screen's store says it is: the host resolves its settings for it.
    @MainActor var device: ClientDevice {
        #if os(macOS)
            switch self {
            case .mac: .mac
            case .phone: .iphone
            }
        #else
            .current
        #endif
    }

    var sizeClass: UserInterfaceSizeClass {
        switch self {
        case .mac: .regular
        case .phone: .compact
        }
    }
}

/// How big a window is.
enum ScreenSize: Equatable, Sendable {
    case fixed(CGSize)
    /// As tall as its content at this width.
    case fitting(width: CGFloat)
}

/// How big a screen is at each layout it has.
struct ScreenSizes: Sendable {
    let mac: ScreenSize?
    let phone: ScreenSize?

    static func mac(_ width: CGFloat, _ height: CGFloat) -> ScreenSizes {
        ScreenSizes(mac: .fixed(CGSize(width: width, height: height)), phone: nil)
    }

    /// As tall as its content.
    static func mac(fitting width: CGFloat) -> ScreenSizes {
        ScreenSizes(mac: .fitting(width: width), phone: nil)
    }

    /// An iPhone's width.
    static func phone(_ height: CGFloat = 844) -> ScreenSizes {
        ScreenSizes(mac: nil, phone: .fixed(CGSize(width: 390, height: height)))
    }

    /// Both, the phone's `phone` tall.
    static func both(_ width: CGFloat, _ height: CGFloat, phone: CGFloat = 844) -> ScreenSizes {
        ScreenSizes(
            mac: .fixed(CGSize(width: width, height: height)), phone: .fixed(CGSize(width: 390, height: phone)))
    }

    subscript(layout: ScreenLayout) -> ScreenSize? {
        switch layout {
        case .mac: mac
        case .phone: phone
        }
    }
}

/// A screen or a component in one prepared state, by its name: what `mise run apps:render` draws, and the app Piton Screens
/// shows on iOS.
struct Screen {
    /// What a screen's window looks like on the Mac.
    enum Chrome {
        /// The Mac app's: no title bar, the traffic lights over the content.
        case window
        /// Only the content: a phone's screen or a component.
        case none
    }

    /// What a screen's content is made with.
    struct Stage {
        /// Connected to a daemon that serves the screen's data.
        let store: Store
        let layout: ScreenLayout
    }

    /// Its feature, then its state: `settings/general`.
    let name: String
    /// What it shows, for the list.
    let about: String
    let sizes: ScreenSizes
    let chrome: Chrome
    let data: FixtureData
    /// What's done to it before its picture: the steps that lead to its state.
    let steps: [Step]
    let content: @MainActor (Stage) async throws -> AnyView

    /// `steps` as `--do` takes them.
    init(
        _ name: String, _ about: String, _ sizes: ScreenSizes, chrome: Chrome = .none,
        data: FixtureData = Fixtures.app(), steps: [String] = [],
        content: @escaping @MainActor (Stage) async throws -> some View
    ) {
        self.name = name
        self.about = about
        self.sizes = sizes
        self.chrome = chrome
        self.data = data
        self.steps = steps.map { text in
            do { return try Step(parsing: text) } catch { preconditionFailure("\(name): \(error)") }
        }
        self.content = { AnyView(try await content($0)) }
    }

    /// Every screen, in the order they're listed. Each feature's are in its own file.
    static let all: [Screen] = {
        var screens =
            windowScreens + previewScreens + sessionScreens + promptSettingsScreens + questionScreens + searchScreens
            + settingsScreens
            + settingRowScreens + trustScreens + credentialScreens
        #if os(macOS)
            screens += setupScreens
        #endif
        return screens + widgetScreens + componentScreens
    }()

    /// The screens `name` means: that one, or a group (`settings/`, `settings/*`).
    static func named(_ name: String) -> [Screen] {
        let group = name.hasSuffix("*") ? String(name.dropLast()) : name
        guard group.hasSuffix("/") || name.hasSuffix("*") else { return all.filter { $0.name == name } }
        return all.filter { $0.name.hasPrefix(group) }
    }
}

extension View {
    /// What the app's window gives every screen inside it, for a screen drawn without the window: its actions and keys, and
    /// the menus, dialogs, tooltips, and pickers over it.
    func inAppWindow(_ stage: Screen.Stage) -> some View { modifier(AppWindow(store: stage.store)) }
}

private struct AppWindow: ViewModifier {
    let store: Store
    @State private var actions: ActionHandler
    @State private var viewer = ImageViewerModel()

    init(store: Store) {
        self.store = store
        _actions = State(initialValue: ActionHandler(store: store))
    }

    func body(content: Content) -> some View {
        content
            .readingType()
            .windowOverlays(store: store, isFront: true)
            .environment(viewer)
            .environment(actions)
            .keyDispatch(actions)
    }
}
