import PitonKit
import SwiftUI

/// How a screen's title sits in the iPhone's navigation bar: large over the content, collapsing as it scrolls (a list),
/// or small in the bar (a screen whose scroll view the bar doesn't track, such as the conversation).
enum PhoneBarTitle {
    case large, inline
}

/// A screen's title in the navigation bar, on iOS: one rule for every screen that has one. The iPad's are left-aligned
/// and larger, in the bar itself (`inlineLarge`), on every screen: in the bar, never over the content, so the
/// conversation's stays in place too. The iPhone's stay as each screen had them (`PhoneBarTitle`). The Mac draws its
/// own top rows (`WindowHeader`) and shows no bar title.
extension View {
    /// This screen's title in the navigation bar, placed by the device's rule; `phone` is how the iPhone shows it.
    func barTitle(_ title: String, phone: PhoneBarTitle) -> some View {
        modifier(BarTitle(title: title, phone: phone))
    }
}

private struct BarTitle: ViewModifier {
    let title: String
    let phone: PhoneBarTitle

    func body(content: Content) -> some View {
        #if os(iOS)
            content
                .navigationTitle(title)
                .toolbarTitleDisplayMode(mode)
        #else
            content.navigationTitle(title)
        #endif
    }

    #if os(iOS)
        @MainActor private var mode: ToolbarTitleDisplayMode {
            switch (ClientDevice.current, phone) {
            case (.ipad, _): .inlineLarge
            case (.iphone, .large), (.mac, .large): .automatic
            case (.iphone, .inline), (.mac, .inline): .inline
            }
        }
    #endif
}
