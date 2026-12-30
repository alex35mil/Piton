#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing
    import WebKit

    @testable import PitonKit
    @testable import PitonUI

    extension FieldTypingTests {
        /// Reading a contained page for comments, in a real web view: the page tries to be in the way. One at a time with the other
        /// tests that need the main thread to themselves: a page loading beside them holds up their clicks.
        @MainActor
        @Suite(.serialized)
        struct PageReading {
            init() {
                let folder = FileManager.default.temporaryDirectory.appending(path: "piton-page-rules-\(getpid())")
                PageIsolation.ruleStore = { WKContentRuleListStore(url: folder) }
            }

            private static let page = """
                <!doctype html><body style="margin:0;font:16px sans-serif">
                <div style="height:100px"></div>
                <section id="account" style="height:100px;width:300px"><h2 style="margin:0">Account</h2>
                <button data-testid="edit" style="width:120px;height:40px">Edit <b>name</b></button></section>
                <ul style="margin:0"><li>One</li><li>Two</li></ul>
                <div id="box" style="height:60px;overflow:auto"><p style="margin:0;height:200px">Long</p><p id="deep">Deep</p></div>
                <div style="height:2000px"></div><input aria-label="Search">
                <script>
                // What the reader uses, broken for the page's own world.
                Document.prototype.elementFromPoint = Document.prototype.querySelector = () => { throw new Error("no") };
                Element.prototype.getBoundingClientRect = () => ({ left: 0, top: 0, right: 0, bottom: 0 });
                JSON.stringify = () => "{}";
                </script></body>
                """

            /// The page, 400 by 300 as drawn, zoomed by `zoom`.
            private func reader(_ zoom: Double = 1) async throws -> (PageReader, WKWebView, NSWindow) {
                let guardian = PageGuardian(html: Data(Self.page.utf8))
                let web = PageWebView(
                    frame: CGRect(x: 0, y: 0, width: 400, height: 300),
                    configuration: try await PageIsolation.configuration(serving: guardian))
                web.navigationDelegate = guardian
                let window = NSWindow(
                    contentRect: web.frame, styleMask: [.borderless], backing: .buffered, defer: false)
                window.isReleasedWhenClosed = false
                window.contentView = web
                web.pageZoom = zoom
                await withCheckedContinuation { loaded in
                    guardian.finished = { loaded.resume() }
                    web.load(URLRequest(url: PageIsolation.address))
                }
                return (PageReader(web, scale: { Double(web.pageZoom) }), web, window)
            }

            private func element(_ part: PagePart?) -> TargetElement? {
                switch part?.target {
                case .element(let element)?: element
                case .position?, nil: nil
                }
            }

            @Test func aPartSaysWhatItIsAndWhere() async throws {
                let (reader, _, window) = try await reader()
                defer { window.close() }
                let title = try #require(element(await reader.part(at: CGPoint(x: 10, y: 105))))
                #expect(title.role == "heading" && title.name == "Account")
                #expect(title.on == .page(tag: "h2", selector: "#account > h2"))
                let pressed = await reader.part(at: CGPoint(x: 110, y: 135))
                let button = try #require(element(pressed))
                guard case .page(let tag, _) = button.on else { return #expect(Bool(false), "on the page") }
                #expect(tag == "button" && button.name == "Edit name" && button.testID == "edit")
                #expect(button.bounds.width == 120 && pressed?.frame.width == 120)
                #expect(await reader.part(at: CGPoint(x: 390, y: 20))?.target != nil)
                let empty = await reader.part(at: CGPoint(x: 350, y: 160))
                #expect(empty?.target == .position(on: .page, x: 350, y: 160) && empty?.frame.size == .zero)
            }

            /// Drawn smaller, a point on screen is another one of the page.
            @Test func aSmallerPageIsReadAtItsScale() async throws {
                let (reader, _, window) = try await reader(0.5)
                defer { window.close() }
                let part = try #require(await reader.part(at: CGPoint(x: 55, y: 67)))
                #expect(element(part)?.testID == "edit" && element(part)?.bounds.width == 120)
                #expect(part.frame.width == 60)
                let picture = try #require(await reader.picture(of: part))
                let image = try #require(NSBitmapImageRep(data: picture))
                // The button and its margin, but where the page's edge cuts it off, at the page's own size.
                #expect(image.size.width == 144 && image.size.height > 80)
            }

            @Test func theKeysWalkTheElements() async throws {
                let (reader, web, window) = try await reader()
                defer { window.close() }
                func go(_ steps: PageReader.Step...) async -> String? {
                    var last: TargetElement?
                    for step in steps { last = element(await reader.part(step)) }
                    return last.map { $0.name ?? $0.text ?? "nothing" }
                }
                #expect(await go(.next) == "Account")
                #expect(await go(.previous) == nil, "nothing before the first")
                #expect(await go(.next) == "Edit name")
                #expect(await go(.outward) == "Account Edit name", "the section around it")
                #expect(await go(.inward) == "Account")
                #expect(await go(.next, .next, .next) == "One")
                #expect(await go(.next, .next, .next, .next) == "Search")
                let scrolled = try await web.evaluateJavaScript("scrollY") as? Double
                #expect(try #require(scrolled) > 1000, "what the keys go to is in view")
            }

            @Test func placesFollowThePage() async throws {
                let (reader, web, window) = try await reader()
                defer { window.close() }
                func target(_ selector: String) -> Target {
                    .element(
                        TargetElement(
                            on: .page(tag: "x", selector: selector),
                            bounds: TargetBounds(x: 0, y: 0, width: 0, height: 0)))
                }
                let targets = [target("#account"), .position(on: .page, x: 5, y: 290), target("#deep"), target("][")]
                let first = try #require(await reader.places(of: targets, now: true))
                #expect(first[0]?.minY == 100 && first[1]?.minY == 290)
                #expect(first[2] == nil, "scrolled out of its box")
                #expect(first[3] == nil, "no selector")

                async let next = reader.places(of: targets, now: false)
                try await Task.sleep(for: .milliseconds(100))
                _ = try await web.evaluateJavaScript("scrollTo(0, 50); 1")
                let moved = try #require(await next)
                #expect(moved[0]?.minY == 50 && moved[1]?.minY == 240)

                async let gone = reader.places(of: targets, now: false)
                try await Task.sleep(for: .milliseconds(100))
                _ = try await web.evaluateJavaScript("document.getElementById('account').remove(); 1")
                #expect(try #require(await gone)[0] == nil)

                await reader.reveal(target("#deep"))
                #expect(try #require(await reader.places(of: targets, now: true))[2] != nil)

                // A later call takes over from one that waits.
                async let waiting = reader.places(of: targets, now: false)
                try await Task.sleep(for: .milliseconds(100))
                #expect(await reader.places(of: [targets[0]], now: true) != nil)
                #expect(await waiting == nil)
            }

            /// A page of its own, in a key window, with the focus.
            private func focused(_ body: String) async throws -> (PageReader, WKWebView, NSWindow) {
                let guardian = PageGuardian(html: Data("<!doctype html><body>\(body)</body>".utf8))
                let web = PageWebView(
                    frame: CGRect(x: 0, y: 0, width: 400, height: 300),
                    configuration: try await PageIsolation.configuration(serving: guardian))
                web.navigationDelegate = guardian
                let window = await KeyWindow.showing(Color.clear, size: CGSize(width: 400, height: 300))
                window.contentView?.addSubview(web)
                await withCheckedContinuation { loaded in
                    guardian.finished = { loaded.resume() }
                    web.load(URLRequest(url: PageIsolation.address))
                }
                window.makeFirstResponder(web)
                return (PageReader(web, scale: { 1 }), web, window)
            }

            private func escape(in window: NSWindow) throws {
                for type in [NSEvent.EventType.keyDown, .keyUp] {
                    window.sendEvent(
                        try #require(
                            NSEvent.keyEvent(
                                with: type, location: .zero, modifierFlags: [],
                                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                                context: nil, characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}",
                                isARepeat: false, keyCode: 53)))
                }
            }

            /// How many Escs, pressed one after another, it takes to leave a page; nil when three don't.
            private func escapes(from body: String, first script: String = "0") async throws -> Int? {
                let (reader, web, window) = try await focused(body)
                defer { window.close() }
                var left = false
                let waiting = Task { left = await reader.escaped() }
                defer { waiting.cancel() }
                // The page's own things are read and set up before the key.
                _ = await reader.places(of: [], now: true)
                _ = try await web.evaluateJavaScript("\(script); 1")
                for press in 1...3 {
                    try escape(in: window)
                    for _ in 0..<25 where !left { try await Task.sleep(for: .milliseconds(20)) }
                    if left { return press }
                }
                return nil
            }

            /// Esc leaves a page that has no use for it, and is the page's while it closes something there.
            @Test func escLeavesOnlyAPageThatHasNoUseForIt() async throws {
                #expect(try await escapes(from: "<p>Hi</p>") == 1)
                #expect(try await escapes(from: "<input autofocus>") == 1, "out of its field too")
                let dialog = "<dialog id=d>Sure?</dialog>"
                #expect(try await escapes(from: dialog, first: "document.getElementById('d').showModal()") == 2)
                let popover = "<div id=p popover>Menu</div>"
                #expect(try await escapes(from: popover, first: "document.getElementById('p').showPopover()") == 2)
                // One that stays whatever is pressed doesn't hold the user.
                let toast = "<div id=p popover=manual>Saved</div>"
                #expect(try await escapes(from: toast, first: "document.getElementById('p').showPopover()") == 1)
            }

            /// Most pages close their own menu without saying they took the key.
            @Test func escIsThePagesWhenItDidSomethingWithIt() async throws {
                let menu = """
                    <div id=m>Menu</div><script>addEventListener("keydown", (e) => {
                    if (e.key === "Escape") document.getElementById("m").hidden = true })</script>
                    """
                #expect(try await escapes(from: menu) == 2, "closing what's closed is no use for it")
            }

            /// The page can't press it for the user, nor does what moves in it by itself hold them.
            @Test func aScriptedEscDoesNothing() async throws {
                let (reader, web, window) = try await focused("<p>Hi</p>")
                defer { window.close() }
                var left = false
                let waiting = Task { left = await reader.escaped() }
                defer { waiting.cancel() }
                _ = await reader.places(of: [], now: true)
                _ = try await web.evaluateJavaScript(
                    "document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); 1")
                try await Task.sleep(for: .milliseconds(200))
                #expect(!left)
                let ticking = """
                    <p id=t></p><script>setInterval(() => { document.getElementById("t").textContent = Date.now() }, 100)
                    </script>
                    """
                #expect(try await escapes(from: ticking) != nil)
            }

            /// Hears the wheel. A page in a window that isn't on screen doesn't scroll by one, so that isn't seen here.
            private final class WheelPage: WKWebView {
                var wheels: [CGFloat] = []
                override func scrollWheel(with event: NSEvent) { wheels.append(event.scrollingDeltaY) }
            }

            /// While a part is chosen the clicks are the pointer's, and the wheel goes on to the page.
            @Test func thePointerTakesClicksAndPassesTheWheelOn() throws {
                let page = WheelPage(frame: CGRect(x: 0, y: 0, width: 400, height: 300))
                let window = NSWindow(
                    contentRect: page.frame, styleMask: [.borderless], backing: .buffered, defer: false)
                window.isReleasedWhenClosed = false
                defer { window.close() }
                window.contentView = NSView(frame: page.frame)
                var said: [PagePointing] = []
                let pointer = PagePointerView(over: page) { said.append($0) }
                window.contentView?.addSubview(page)
                window.contentView?.addSubview(pointer)
                #expect(window.contentView?.hitTest(CGPoint(x: 50, y: 50)) === pointer)
                func click(_ type: NSEvent.EventType) throws -> NSEvent {
                    try #require(
                        NSEvent.mouseEvent(
                            with: type, location: CGPoint(x: 50, y: 290), modifierFlags: [], timestamp: 0,
                            windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
                    )
                }
                pointer.mouseDown(with: try click(.leftMouseDown))
                pointer.mouseUp(with: try click(.leftMouseUp))
                #expect(said == [.chose(CGPoint(x: 50, y: 10))])
                let wheel = try #require(
                    CGEvent(
                        scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: -80, wheel2: 0, wheel3: 0))
                pointer.scrollWheel(with: try #require(NSEvent(cgEvent: wheel)))
                #expect(page.wheels == [-80])
            }

            /// The page sees nothing of it, and has no way to the app.
            @Test func thePageSeesNothingOfTheReader() async throws {
                let (reader, web, window) = try await reader()
                defer { window.close() }
                _ = await reader.part(at: CGPoint(x: 10, y: 105))
                let seen = try await web.evaluateJavaScript(
                    "[typeof reader, typeof webkit === 'undefined' ? 'none' : typeof webkit.messageHandlers?.piton].join()"
                )
                #expect((seen as? String)?.hasPrefix("undefined,") == true)
                #expect((seen as? String)?.contains("object") == false)
            }
        }
    }
#endif
