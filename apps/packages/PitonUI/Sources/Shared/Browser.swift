import Foundation

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A file on this device, opened in the app that opens its kind: a daemon's file only when it runs here, so never on iOS.
enum LocalFile {
    @MainActor
    static func open(_ path: String) {
        #if os(macOS)
            NSWorkspace.shared.open(URL(fileURLWithPath: path))
        #endif
    }
}

/// The system's default browser: what the apps' Open … Page actions hand a web page to.
enum Browser {
    @MainActor
    static func open(_ link: String) {
        guard let url = URL(string: link), url.scheme == "https" || url.scheme == "http" else { return }
        #if os(macOS)
            NSWorkspace.shared.open(url)
        #else
            UIApplication.shared.open(url)
        #endif
    }
}
