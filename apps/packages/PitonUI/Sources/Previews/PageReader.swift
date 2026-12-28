import Foundation
import PitonKit
import WebKit

/// A part of the shown page: what it is, and where it is now in the page's view, as drawn.
struct PagePart: Sendable, Equatable {
    let target: Target
    /// Its visible part; for a position, the point with no size.
    let frame: CGRect
}

/// Reads a contained page (`PageIsolation`): for comments, what's at a point, the next element for the keys, where the
/// commented parts are as the page moves, and a picture of one; and whether the page had a use for Esc.
///
/// It runs in a script world of its own (`WKContentWorld`): the page can't see or change what's there, nor call the app.
/// The app calls in and gets JSON back. Everything in it is the page's word: it's decoded into the few types here, and
/// never run.
@MainActor
final class PageReader {
    private weak var web: WKWebView?
    /// What a CSS pixel of the page is on screen.
    private let scale: () -> Double

    init(_ web: WKWebView, scale: @escaping () -> Double) {
        self.web = web
        self.scale = scale
    }

    /// A step the keys make from one element to another.
    enum Step: String {
        case next, previous
        /// To the element around it, and into it.
        case outward, inward
    }

    /// What's at `point` of the view.
    func part(at point: CGPoint) async -> PagePart? {
        await part("at(x, y)", ["x": point.x / scale(), "y": point.y / scale()])
    }

    /// The element `step` goes to from the last part read here, scrolled into view; the first one in view when there was
    /// none, and nil when there's nowhere to go.
    func part(_ step: Step) async -> PagePart? { await part("step(kind)", ["kind": step.rawValue]) }

    /// Scrolls the page to `target`, when it's there.
    func reveal(_ target: Target) async {
        _ = await call("reveal(target)", ["target": Self.object(target)], as: Bool.self)
    }

    /// Where each of `targets` is, nil for one that isn't in view. Waits until one moved, came, or went since the last
    /// answer, unless `now`. Nil when the page is gone, or a later call took over.
    func places(of targets: [Target], now: Bool) async -> [CGRect?]? {
        let found = await call(
            "places(targets, now)", ["targets": targets.map(Self.object), "now": now], as: [Box?].self)
        return found.map { $0.map { $0?.frame(scale()) } }
    }

    /// Waits until the loaded page is on screen: `didFinish` comes before its first frame, and until then its web view is
    /// plain white. In a window nobody sees, that's once somebody does. Returns at once when the page is gone.
    func painted() async { _ = await call("painted()", [:], as: Bool.self) }

    /// Waits until the user presses Esc in the page and the page has no use for it. False when the page is gone, or a later
    /// call took over.
    func escaped() async -> Bool { await call("escaped()", [:], as: Bool.self) ?? false }

    /// The part of the view around `part`, as a PNG. An element with a margin; around a position, enough to know the place.
    func picture(of part: PagePart) async -> Data? {
        guard let web else { return nil }
        let scale = scale()
        let whole = CGRect(origin: .zero, size: CGSize(width: web.bounds.width, height: web.bounds.height))
        let unit = Self.viewUnit(web, scale)
        let margin: CGSize =
            switch part.target {
            case .element: CGSize(width: 24, height: 24)
            case .position: CGSize(width: 180, height: 120)
            }
        let frame = CGRect(
            x: part.frame.minX / unit, y: part.frame.minY / unit, width: part.frame.width / unit,
            height: part.frame.height / unit
        )
        .insetBy(dx: -margin.width * scale / unit, dy: -margin.height * scale / unit)
        .intersection(whole)
        guard !frame.isNull, frame.width >= 1, frame.height >= 1 else { return nil }
        let configuration = WKSnapshotConfiguration()
        configuration.rect = frame
        // As wide as the page has it, so a page drawn small is readable.
        configuration.snapshotWidth = NSNumber(value: Double(frame.width) * unit / scale)
        return try? await web.takeSnapshot(configuration: configuration).png
    }

    /// What a point of the web view's own coordinates is on screen: the Mac zooms the page in the view, iOS scales the view.
    private static func viewUnit(_ web: WKWebView, _ scale: Double) -> Double {
        #if os(macOS)
            1
        #else
            scale
        #endif
    }

    // MARK: The page's side

    private struct Box: Decodable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double

        func frame(_ scale: Double) -> CGRect {
            CGRect(x: x * scale, y: y * scale, width: width * scale, height: height * scale)
        }
    }

    private struct Part: Decodable {
        let target: Target
        let box: Box
    }

    private static let world = WKContentWorld.world(name: "piton-reader")

    private func part(_ expression: String, _ arguments: [String: Any]) async -> PagePart? {
        guard let part = await call(expression, arguments, as: Part?.self) ?? nil else { return nil }
        return PagePart(target: part.target, frame: part.box.frame(scale()))
    }

    private func call<T: Decodable>(_ expression: String, _ arguments: [String: Any], as type: T.Type) async -> T? {
        let script =
            "globalThis.reader ??= (() => {\(Self.script)})(); return JSON.stringify(await reader.\(expression))"
        let answer = await withCheckedContinuation { run(script, arguments, answering: $0) }
        return answer.flatMap { try? JSONDecoder().decode(type, from: Data($0.utf8)) }
    }

    /// Leaves only the script waiting, not the web view with it: a closed page's goes, which ends what waits there.
    private func run(
        _ script: String, _ arguments: [String: Any], answering waiting: CheckedContinuation<String?, Never>
    ) {
        guard let web else { return waiting.resume(returning: nil) }
        web.callAsyncJavaScript(script, arguments: arguments, in: nil, in: Self.world) { answer in
            waiting.resume(returning: (try? answer.get()) as? String)
        }
    }

    /// `target` as the script takes it. One on a Simulator's screen is nowhere on a page.
    private static func object(_ target: Target) -> [String: Any] {
        switch target {
        case .element(let element):
            switch element.on {
            case .page(_, let selector): ["selector": selector]
            case .simulator: ["selector": ""]
            }
        case .position(.page, let x, let y): ["x": x, "y": y]
        case .position(.simulator, _, _): ["selector": ""]
        }
    }

    private static let script = #"""
        const root = document.documentElement;
        const short = (text) => (text ?? "").replace(/\s+/g, " ").trim().slice(0, 120) || undefined;
        let current = null;

        // An element's visible box: within the window and everything around it that cuts it off. Null when nothing shows.
        const visible = (element) => {
            const rect = element.getBoundingClientRect();
            let [left, top, right, bottom] = [rect.left, rect.top, rect.right, rect.bottom];
            const cut = (l, t, r, b) => {
                [left, top, right, bottom] = [Math.max(left, l), Math.max(top, t), Math.min(right, r), Math.min(bottom, b)];
            };
            for (let around = element.parentElement; around && around !== document.body && around !== root; around = around.parentElement) {
                const style = getComputedStyle(around);
                if (style.overflowX === "visible" && style.overflowY === "visible") continue;
                const edge = around.getBoundingClientRect();
                cut(edge.left, edge.top, edge.right, edge.bottom);
            }
            cut(0, 0, innerWidth, innerHeight);
            return right - left >= 1 && bottom - top >= 1 ? { left, top, right, bottom } : null;
        };
        // A box of the layout, as the window shows it (pinched larger, or scaled to fit).
        const shown = ({ left, top, right, bottom }) => {
            const view = visualViewport;
            return {
                x: (left - view.offsetLeft) * view.scale, y: (top - view.offsetTop) * view.scale,
                width: (right - left) * view.scale, height: (bottom - top) * view.scale,
            };
        };

        const roles = {
            A: (e) => e.hasAttribute("href") && "link", BUTTON: () => "button", SUMMARY: () => "button", IMG: () => "img",
            NAV: () => "navigation", MAIN: () => "main", HEADER: () => "banner", FOOTER: () => "contentinfo", ASIDE: () => "complementary",
            UL: () => "list", OL: () => "list", LI: () => "listitem", TABLE: () => "table", TR: () => "row", TD: () => "cell",
            TH: () => "columnheader", SELECT: () => "combobox", TEXTAREA: () => "textbox", DIALOG: () => "dialog", FORM: () => "form",
            INPUT: (e) => ({ checkbox: "checkbox", radio: "radio", range: "slider", number: "spinbutton", search: "searchbox",
                button: "button", submit: "button", reset: "button", image: "button" })[e.type] ?? "textbox",
        };
        const roleOf = (element) =>
            short(element.getAttribute("role")) ?? (/^H[1-6]$/.test(element.tagName) ? "heading" : roles[element.tagName]?.(element) || undefined);
        const named = new Set(["button", "link", "heading", "tab", "menuitem", "option", "checkbox", "radio", "switch", "cell", "columnheader"]);
        const nameOf = (element, role) => {
            const by = element.getAttribute("aria-labelledby")?.split(/\s+/).map((id) => document.getElementById(id)?.textContent).join(" ");
            const label = [...(element.labels ?? [])].map((label) => label.textContent).join(" ");
            return short(element.getAttribute("aria-label")) ?? short(by) ?? short(label) ?? short(element.getAttribute("alt"))
                ?? short(element.getAttribute("placeholder")) ?? (named.has(role) ? short(element.innerText) : undefined)
                ?? short(element.getAttribute("title"));
        };
        const only = (selector) => { try { return document.querySelectorAll(selector).length === 1; } catch { return false; } };
        // From the closest id down, by place among siblings of a kind.
        const selectorOf = (element) => {
            const steps = [];
            for (let at = element; at && at !== root; at = at.parentElement) {
                const id = at.id && `#${CSS.escape(at.id)}`;
                if (id && only(id)) { steps.unshift(id); break; }
                const tag = at.localName;
                const same = [...(at.parentElement?.children ?? [])].filter((other) => other.localName === tag);
                steps.unshift(same.length > 1 ? `${CSS.escape(tag)}:nth-of-type(${same.indexOf(at) + 1})` : CSS.escape(tag));
            }
            return steps.join(" > ");
        };

        const partOf = (element) => {
            const box = visible(element);
            if (!box) return null;
            current = element;
            const rect = element.getBoundingClientRect();
            const role = roleOf(element);
            return {
                target: {
                    kind: "element", on: "page", tag: element.localName.slice(0, 40), role, name: nameOf(element, role),
                    test_id: short(element.dataset?.testid ?? element.dataset?.testId ?? element.dataset?.test),
                    text: short(element.innerText), selector: selectorOf(element),
                    bounds: { x: rect.left + scrollX, y: rect.top + scrollY, width: rect.width, height: rect.height },
                },
                box: shown(box),
            };
        };

        const at = (x, y) => {
            const view = visualViewport;
            const [left, top] = [x / view.scale + view.offsetLeft, y / view.scale + view.offsetTop];
            const element = document.elementFromPoint(left, top);
            const part = element && element !== root && element !== document.body ? partOf(element) : null;
            if (part) return part;
            current = null;
            return {
                target: { kind: "position", on: "page", x: left + scrollX, y: top + scrollY },
                box: shown({ left, top, right: left, bottom: top }),
            };
        };

        // What the keys stop at: what's used, what's drawn, and what has words of its own.
        const uses = "a, button, input, select, textarea, summary, img, svg, video, canvas, h1, h2, h3, h4, h5, h6, [role]";
        const stops = (element) =>
            !element.closest("svg *, script, style, template") &&
            (element.matches(uses) || [...element.childNodes].some((node) => node.nodeType === 3 && node.data.trim()));
        const drawn = (element) => {
            const rect = element.getBoundingClientRect();
            return rect.width >= 1 && rect.height >= 1 && getComputedStyle(element).visibility === "visible";
        };
        const same = (a, b) => {
            const [one, other] = [a.getBoundingClientRect(), b.getBoundingClientRect()];
            return ["left", "top", "right", "bottom"].every((side) => Math.abs(one[side] - other[side]) < 1);
        };
        const goingTo = (kind) => {
            const from = current?.isConnected ? current : null;
            if (kind === "outward") {
                let around = from?.parentElement;
                while (around && around !== document.body && around !== root && same(around, from)) around = around.parentElement;
                return around && around !== document.body && around !== root ? around : null;
            }
            if (kind === "inward") {
                const inside = from ? [...from.querySelectorAll("*")] : [];
                return inside.find((element) => drawn(element) && !same(element, from) && !element.closest("svg *")) ?? null;
            }
            const all = [...document.body.querySelectorAll("*")].filter((element) => stops(element) && drawn(element));
            if (!from) return all.find(visible) ?? all[0] ?? null;
            const side = kind === "next" ? Node.DOCUMENT_POSITION_FOLLOWING : Node.DOCUMENT_POSITION_PRECEDING;
            const there = all.filter((element) => from.compareDocumentPosition(element) & side);
            return (kind === "next" ? there[0] : there.at(-1)) ?? null;
        };
        const step = (kind) => {
            const element = goingTo(kind);
            if (!element) return null;
            if (kind !== "outward") element.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
            return partOf(element);
        };

        const find = (selector) => { try { return document.querySelector(selector); } catch { return null; } };
        const reveal = ({ selector, x, y }) => {
            if (selector) {
                const element = find(selector);
                if (element && drawn(element)) element.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
            } else if (y < scrollY || y > scrollY + innerHeight || x < scrollX || x > scrollX + innerWidth) {
                scrollTo({ left: x - innerWidth / 2, top: y - innerHeight / 2, behavior: "instant" });
            }
            return true;
        };
        const placeOf = ({ selector, x, y }) => {
            if (selector) {
                const element = find(selector);
                const box = element && drawn(element) ? visible(element) : null;
                return box && shown(box);
            }
            const [left, top] = [x - scrollX, y - scrollY];
            const inside = left >= 0 && top >= 0 && left <= innerWidth && top <= innerHeight;
            return inside ? shown({ left, top, right: left, bottom: top }) : null;
        };

        // Something that may move a part happened: then the next frame, or a moment when none is drawn.
        const moved = () => new Promise((done) => {
            const stop = new AbortController();
            const mutations = new MutationObserver(() => happened());
            const happened = () => {
                stop.abort();
                mutations.disconnect();
                const timer = setTimeout(done, 100);
                requestAnimationFrame(() => { clearTimeout(timer); done(); });
            };
            const heard = { capture: true, passive: true, signal: stop.signal };
            for (const name of ["scroll", "resize", "load", "toggle", "transitionrun", "transitionend", "animationstart", "animationend"])
                addEventListener(name, happened, heard);
            for (const name of ["scroll", "resize"]) visualViewport.addEventListener(name, happened, heard);
            mutations.observe(root, { subtree: true, childList: true, attributes: true, characterData: true });
            replaced = happened;
        });
        let [turn, last, replaced] = [0, "", () => {}];
        const places = async (targets, now) => {
            const mine = ++turn;
            replaced();
            for (;;) {
                const found = targets.map(placeOf);
                const said = JSON.stringify(found);
                if (now || said !== last) {
                    last = said;
                    return found;
                }
                await moved();
                if (mine !== turn) return null;
            }
        };

        // A frame's callbacks run before it's drawn and sent off, and a task after.
        const painted = () => new Promise((done) => requestAnimationFrame(() => setTimeout(() => done(true), 0)));

        // Esc is the page's when something is open that it closes, or when it changed anything: most pages that close something
        // of their own by it don't say they took the key. Only the user's own key counts, so the page can't press it.
        let left = () => {};
        const escaped = () => new Promise((done) => {
            left(false);
            left = done;
        });
        addEventListener("keydown", (event) => {
            if (!event.isTrusted || event.key !== "Escape" || event.isComposing) return;
            const closes = document.querySelector(":modal")
                || [...document.querySelectorAll(":popover-open")].some((popover) => popover.popover !== "manual");
            if (closes) return;
            const field = document.activeElement;
            const text = field?.value;
            let changed = false;
            // Set to what it was already, nothing changed: a page may close what's closed on every Esc.
            const look = (records) => {
                changed ||= records.some(({ type, target, attributeName, attributeNamespace, oldValue }) => {
                    if (type === "childList") return true;
                    if (type === "characterData") return target.data !== oldValue;
                    return target.getAttributeNS(attributeNamespace, attributeName) !== oldValue;
                });
            };
            const changes = new MutationObserver(look);
            changes.observe(root, { subtree: true, childList: true, attributeOldValue: true, characterDataOldValue: true });
            // Once every listener had it.
            setTimeout(() => {
                look(changes.takeRecords());
                changes.disconnect();
                const used = changed || event.defaultPrevented || document.activeElement !== field || field?.value !== text;
                if (!used) left(true);
            }, 0);
        }, { capture: true });
        return { at, step, reveal, places, painted, escaped };
        """#
}
