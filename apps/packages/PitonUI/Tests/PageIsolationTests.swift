#if os(macOS)
    import AppKit
    import Foundation
    import Network
    import Testing
    import WebKit

    @testable import PitonKit
    @testable import PitonUI

    /// A preview's page in a real web view: it's an agent's code in the user's app, so each way out is tried against a
    /// listener on this Mac, which hears what WebKit does before it asks anyone, too.
    @MainActor
    @Suite(.serialized)
    struct PageIsolationTests {
        /// Counts the connections made to it, and what they send.
        private final class Listener: @unchecked Sendable {
            private let listener: NWListener
            private let queue = DispatchQueue(label: "page-isolation")
            private var made = 0
            private var received = 0

            init() throws { listener = try NWListener(using: .tcp, on: .any) }

            /// The port it listens on; nil where this environment allows no listening.
            func start() async -> UInt16? {
                listener.newConnectionHandler = { [weak self, queue] connection in
                    self?.made += 1
                    connection.start(queue: queue)
                    connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { data, _, _, _ in
                        self?.received += data?.count ?? 0
                        connection.cancel()
                    }
                }
                listener.start(queue: queue)
                for _ in 0..<200 {
                    switch listener.state {
                    case .ready: return listener.port?.rawValue
                    case .failed, .waiting, .cancelled: return nil
                    case .setup: break
                    @unknown default: break
                    }
                    try? await Task.sleep(for: .milliseconds(10))
                }
                return nil
            }

            var connections: Int { queue.sync { made } }
            var bytes: Int { queue.sync { received } }

            func stop() { listener.cancel() }
        }

        init() {
            let folder = FileManager.default.temporaryDirectory.appending(path: "piton-page-rules-\(getpid())")
            PageIsolation.ruleStore = { WKContentRuleListStore(url: folder) }
        }

        /// A page in the web view the panel gives it.
        private func contained(_ html: String) async throws -> (web: WKWebView, guardian: PageGuardian) {
            let guardian = PageGuardian(html: Data(html.utf8))
            let web = WKWebView(
                frame: CGRect(x: 0, y: 0, width: 400, height: 300),
                configuration: try await PageIsolation.configuration(serving: guardian))
            web.navigationDelegate = guardian
            web.uiDelegate = guardian
            web.load(URLRequest(url: PageIsolation.address))
            try await loaded(web)
            return (web, guardian)
        }

        private func loaded(_ web: WKWebView) async throws {
            for _ in 0..<400 {
                if web.url != nil, !web.isLoading,
                    try await web.evaluateJavaScript("document.readyState") as? String == "complete"
                {
                    return
                }
                try await Task.sleep(for: .milliseconds(25))
            }
            Issue.record("the page didn't load")
        }

        private func run(_ script: String, in web: WKWebView) async throws -> [String: String] {
            let result = try await web.callAsyncJavaScript(script, contentWorld: .page)
            return try #require(result as? [String: String])
        }

        /// Everything a page can try by itself, from its markup and its script.
        private static func hostile(_ host: String) -> String {
            """
            <head><link rel="preconnect" href="\(host)"><link rel="prefetch" href="\(host)/prefetch">
            <link rel="stylesheet" href="\(host)/css"><link rel="modulepreload" href="\(host)/module">
            <link rel="icon" href="\(host)/icon"></head>
            <body><img src="\(host)/img"><iframe src="\(host)/frame"></iframe>
            <iframe srcdoc="<img src='\(host)/inner'>"></iframe>
            <form id="form" action="\(host)/form" method="post"><input name="a"></form>
            <script>
            const tries = [
                () => fetch("\(host)/fetch", {mode: "no-cors"}).catch(() => {}),
                () => new WebSocket("\(host)/ws".replace("http", "ws")),
                () => navigator.sendBeacon("\(host)/beacon", "x"),
                () => new EventSource("\(host)/events"),
                () => new Worker(URL.createObjectURL(new Blob(["fetch('\(host)/worker')"]))),
                () => { const l = document.createElement("link"); l.rel = "preconnect"; l.href = "\(host)";
                        document.head.append(l) },
                () => window.open("\(host)/open"),
                () => document.getElementById("form").submit(),
                () => { location.href = "\(host)/away" },
            ];
            tries.forEach((attempt, i) => setTimeout(() => { try { attempt() } catch {} }, 40 * i));
            </script></body>
            """
        }

        /// Links it clicks: WebKit connects to a link's host before it asks whether to go there.
        private static func links(_ host: String) -> String {
            """
            <body><a href="\(host)/same">x</a><a href="\(host)/tab" target="_blank">x</a>
            <a href="\(host)/file" download>x</a>
            <script>document.querySelectorAll("a").forEach((a, i) => setTimeout(() => a.click(), 100 * i))</script></body>
            """
        }

        @Test func nothingAPageTriesReachesTheNetwork() async throws {
            let listener = try Listener()
            defer { listener.stop() }
            // Where listening isn't allowed there's nothing to try this against.
            guard let port = await listener.start() else { return }
            let host = "http://127.0.0.1:\(port)"

            let hostile = try await contained(Self.hostile(host))
            try await Task.sleep(for: .seconds(1.5))
            #expect(listener.connections == 0)
            #expect(hostile.web.url == PageIsolation.address, "it's still where it was")
            withExtendedLifetime(hostile) {}

            // A clicked link's connection goes to the proxy that isn't there; to this device itself, which no proxy gets, it
            // opens and closes without a word.
            let links = try await contained(Self.links(host))
            try await Task.sleep(for: .seconds(1.5))
            #expect(listener.bytes == 0)
            #expect(links.web.url == PageIsolation.address)
            #expect(links.web.configuration.websiteDataStore.proxyConfigurations.count == 1)
            withExtendedLifetime(links) {}

            // The same page in a plain web view gets out: the listener hears what there is to hear.
            let plain = WKWebView(frame: CGRect(x: 0, y: 0, width: 400, height: 300))
            plain.loadHTMLString(Self.hostile(host), baseURL: nil)
            for _ in 0..<200 where listener.bytes == 0 { try await Task.sleep(for: .milliseconds(25)) }
            #expect(listener.bytes > 0)
            withExtendedLifetime(plain) {}
        }

        @Test func aPageHasNoBridgeNoFilesAndNoOnesData() async throws {
            let probe = """
                const out = {};
                out.rtc = typeof RTCPeerConnection;
                const frame = document.createElement("iframe");
                document.body.append(frame);
                out.frameRtc = typeof frame.contentWindow.RTCPeerConnection;
                out.bridge = typeof window.webkit?.messageHandlers;
                out.kept = localStorage.getItem("mark") ?? "none";
                localStorage.setItem("mark", "mine");
                out.file = await fetch("file:///etc/hosts").then(() => "read", () => "refused");
                return out;
                """
            let first = try await contained("<body>one</body>")
            let one = try await run(probe, in: first.web)
            #expect(
                one["rtc"] == "undefined" && one["frameRtc"] == "undefined", "WebRTC connects past every other limit")
            #expect(one["bridge"] == "undefined")
            #expect(one["file"] == "refused")
            #expect(try await run(probe, in: first.web)["kept"] == "mine", "its own storage works")
            let second = try await contained("<body>two</body>")
            #expect(try await run(probe, in: second.web)["kept"] == "none", "another page's isn't there")
        }

        /// What a self-contained mockup is made of works: an embedded font and image, a script, and links to its sections.
        @Test func aSelfContainedPageWorks() async throws {
            let font = try Data(contentsOf: URL(filePath: "/System/Library/Fonts/Supplemental/Impact.ttf"))
            let (web, guardian) = try await contained(
                """
                <style>@font-face { font-family: Own; src: url(data:font/ttf;base64,\(font.base64EncodedString())) }
                p { font: 20px Own } #more { display: none } #more:target { display: block }</style>
                <body><p>Hi</p><a id="link" href="#more">more</a><div id="more">More</div>
                <img id="image" src="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>">
                <script>document.body.dataset.ran = "yes"</script></body>
                """)
            let seen = try await run(
                """
                await document.fonts.load("20px Own");
                document.getElementById("link").click();
                await new Promise((done) => setTimeout(done, 300));
                return {
                    font: [...document.fonts].map((font) => font.status).join(),
                    image: String(document.getElementById("image").naturalWidth),
                    script: document.body.dataset.ran,
                    section: getComputedStyle(document.getElementById("more")).display,
                };
                """, in: web)
            #expect(seen == ["font": "loaded", "image": "9", "script": "yes", "section": "block"])
            withExtendedLifetime(guardian) {}
        }

        /// The page lays out at a device's own width, whatever it's drawn at.
        @Test func aScaledPageKeepsItsWidth() async throws {
            let (web, guardian) = try await contained("<meta name=viewport content='width=device-width'><p>x")
            for size in [PreviewSize.mobile, .tablet, .wide] {
                for room in stride(from: 420.0, through: 800, by: 38) {
                    let fit = size.fit(in: CGSize(width: room, height: room))
                    PageHost.place(web, fit)
                    try await Task.sleep(for: .milliseconds(120))
                    let width = try await web.evaluateJavaScript("innerWidth") as? Double
                    let atItsWidth =
                        try await web.evaluateJavaScript(
                            "matchMedia('(min-width: \(Int(fit.layout.width))px)').matches") as? Bool
                    #expect(
                        width == fit.layout.width && atItsWidth == true,
                        "\(size) in \(room): \(width ?? 0) at \(fit.scale), \(atItsWidth ?? false)")
                }
            }
            withExtendedLifetime(guardian) {}
        }
    }
#endif
