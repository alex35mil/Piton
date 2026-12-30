import Foundation
import Network
import WebKit

/// Everything that keeps a preview's page contained. The page is code an agent wrote, running in the user's app outside
/// the agent's sandbox, so it gets nothing: no network (it would be a way out of that sandbox), no files, no bridge to
/// Piton, and no data of another page. Each limit covers what the others don't:
///
/// - **A scheme of its own,** whose handler answers with this one page: no file or web address is its origin.
/// - **A content security policy** in the answer's headers, where the page can't take it out: only what's inline loads.
/// - **Content rules** that block every load but the page's. The policy lets `<link rel="preconnect">` connect, which
///   tells a host its name.
/// - **Navigation** refused, but within the page (`#section`): so are forms, redirects, new windows, and downloads.
/// - **Lockdown Mode** for the page: no WebRTC, which neither the policy nor the rules cover (no WebGL or WebAssembly
///   either).
/// - **A proxy that isn't there** for its data store. Clicking a link connects to its host before the navigation is
///   refused, from outside the page, where the content rules don't see it: that goes to the proxy, and nowhere. Only this
///   device's own addresses are never sent to a proxy: such a connection opens and closes empty.
/// - **A data store in memory** of its own.
///
/// No message handler is added to it, and what Piton reads of it for comments runs in a script world the page can't see
/// (`PageReader`). What it asks the user for (camera, files, motion) is refused. See
/// "Previews" in docs/design.md; `PageIsolationTests` tries each way out.
@MainActor
enum PageIsolation {
    static let scheme = "piton-preview"
    /// The page's address: the only one that's answered.
    static let address = URL(string: "\(scheme)://page/")!

    static let policy = [
        "default-src 'none'", "script-src 'unsafe-inline' 'unsafe-eval'", "style-src 'unsafe-inline'",
        "img-src data: blob:", "font-src data: blob:", "media-src data: blob:", "form-action 'none'", "base-uri 'none'",
    ].joined(separator: "; ")

    private static let rules = """
        [{"trigger": {"url-filter": ".*"}, "action": {"type": "block"}},
         {"trigger": {"url-filter": "^\(scheme):"}, "action": {"type": "ignore-previous-rules"}}]
        """

    /// Where the compiled rules are kept: the app's own folder. Tests and the screens' renderer, which have none, name
    /// one.
    static var ruleStore: @MainActor () -> WKContentRuleListStore? = { .default() }

    /// The page can't be shown: its content rules, without which nothing is loaded, didn't compile.
    struct Unavailable: Error, CustomStringConvertible {
        let reason: String
        var description: String { "The mockup can't be shown safely: \(reason)" }
    }

    /// The configuration of a web view that shows only what `guardian` serves.
    static func configuration(serving guardian: PageGuardian) async throws -> WKWebViewConfiguration {
        guard let store = ruleStore() else { throw Unavailable(reason: "there's no place for its rules") }
        let blocked: WKContentRuleList
        do {
            guard
                let list = try await store.compileContentRuleList(
                    forIdentifier: "preview-pages", encodedContentRuleList: rules)
            else { throw Unavailable(reason: "its rules are empty") }
            blocked = list
        } catch let error as Unavailable {
            throw error
        } catch {
            throw Unavailable(reason: error.localizedDescription)
        }
        let configuration = WKWebViewConfiguration()
        configuration.setURLSchemeHandler(guardian, forURLScheme: scheme)
        configuration.userContentController.add(blocked)
        let data = WKWebsiteDataStore.nonPersistent()
        // The discard port of this device: nothing answers there.
        data.proxyConfigurations = [
            ProxyConfiguration(socksv5Proxy: .hostPort(host: .ipv4(.loopback), port: 9))
        ]
        configuration.websiteDataStore = data
        configuration.defaultWebpagePreferences.isLockdownModeEnabled = true
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        configuration.allowsAirPlayForMediaPlayback = false
        #if os(iOS)
            configuration.allowsInlineMediaPlayback = true
            configuration.allowsPictureInPictureMediaPlayback = false
            configuration.dataDetectorTypes = []
        #endif
        return configuration
    }
}

/// One page's web view's delegate: answers its one address with the page, and refuses the rest.
@MainActor
final class PageGuardian: NSObject, WKURLSchemeHandler, WKNavigationDelegate, WKUIDelegate {
    private let html: Data
    /// The page's process ended, or it didn't load, and why.
    var failed: @MainActor (String) -> Void = { _ in }
    /// The page is loaded.
    var finished: @MainActor () -> Void = {}
    private var loaded = false

    init(html: Data) { self.html = html }

    // MARK: Its page

    func webView(_ webView: WKWebView, start task: any WKURLSchemeTask) {
        guard let url = task.request.url, Self.isPage(url),
            let response = HTTPURLResponse(
                url: url, statusCode: 200, httpVersion: "HTTP/1.1",
                headerFields: [
                    "Content-Type": "text/html; charset=utf-8",
                    "Content-Security-Policy": PageIsolation.policy,
                    "Referrer-Policy": "no-referrer",
                    "X-DNS-Prefetch-Control": "off",
                ])
        else {
            task.didFailWithError(URLError(.noPermissionsToReadFile))
            return
        }
        task.didReceive(response)
        task.didReceive(html)
        task.didFinish()
    }

    func webView(_ webView: WKWebView, stop task: any WKURLSchemeTask) {}

    /// Whether `url` is the page's, wherever in it.
    private static func isPage(_ url: URL) -> Bool {
        var parts = URLComponents(url: url, resolvingAgainstBaseURL: false)
        parts?.fragment = nil
        return parts?.url == PageIsolation.address
    }

    // MARK: Where it goes

    func webView(
        _ webView: WKWebView, decidePolicyFor action: WKNavigationAction, preferences: WKWebpagePreferences,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy, WKWebpagePreferences) -> Void
    ) {
        decisionHandler(allows(action) ? .allow : .cancel, preferences)
    }

    private func allows(_ action: WKNavigationAction) -> Bool {
        guard !action.shouldPerformDownload, action.targetFrame?.isMainFrame == true, let url = action.request.url,
            Self.isPage(url)
        else { return false }
        // The first load, then only moves within the page: loading it again would drop what was done in it.
        if loaded { return url.fragment() != nil }
        loaded = true
        return true
    }

    func webView(
        _ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
        decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
    ) {
        decisionHandler(response.isForMainFrame && response.canShowMIMEType ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation _: WKNavigation!, withError error: any Error) {
        failed(error.localizedDescription)
    }

    func webView(_ webView: WKWebView, didFinish _: WKNavigation!) { finished() }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        failed("It stopped working: it may use too much memory.")
    }

    // MARK: What it asks for

    func webView(
        _ webView: WKWebView, createWebViewWith _: WKWebViewConfiguration, for _: WKNavigationAction,
        windowFeatures _: WKWindowFeatures
    ) -> WKWebView? { nil }

    func webView(
        _ webView: WKWebView, requestMediaCapturePermissionFor _: WKSecurityOrigin, initiatedByFrame _: WKFrameInfo,
        type _: WKMediaCaptureType, decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void
    ) { decisionHandler(.deny) }

    func webView(
        _ webView: WKWebView, runOpenPanelWith _: WKOpenPanelParameters, initiatedByFrame _: WKFrameInfo,
        completionHandler: @escaping @MainActor ([URL]?) -> Void
    ) { completionHandler(nil) }

    #if os(iOS)
        func webView(
            _ webView: WKWebView, requestDeviceOrientationAndMotionPermissionFor _: WKSecurityOrigin,
            initiatedByFrame _: WKFrameInfo, decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void
        ) { decisionHandler(.deny) }
    #endif
}
