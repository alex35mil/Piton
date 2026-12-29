/**
 * The elements of a page, as the tools list them. A script reads each frame: what an agent can use, and what there is to
 * read. Roles and names are Chromium's own, as assistive technology gets them; the selector is made as the Review Panel makes
 * one for a comment (`PageReader.swift`), so both name an element the same way. All of it is the page's word.
 */

import type { Frame, Page } from "playwright-core"

import { type Shown, type ShownElement, visiblePart } from "../app.js"
import type { Bounds, Point } from "../target.js"

/** What the script reads of one element. Its places are in its frame's window. */
interface ReadElement {
    tag: string
    selector: string
    role?: string
    name?: string
    value?: string
    test_id?: string
    text?: string
    box: Bounds
    /** What's left of it once everything around it cut it off. */
    visible: Bounds | null
    focused: boolean
    selected: boolean
    enabled: boolean
}

interface ReadFrame {
    scroll: Point
    window: { width: number; height: number }
    elements: ReadElement[]
}

/** The most elements read of one frame. */
const MOST = 2000

/**
 * Runs in the page. As text, and not a function of this file: what compiles this package may add helpers to a function that
 * the page doesn't have.
 */
const SCRIPT = String.raw`(() => {
    const most = ${MOST};
    const line = (text, limit = 300) => (text ?? "").replace(/\s+/g, " ").trim().slice(0, limit) || undefined;
    const controls = new Set(["button", "checkbox", "combobox", "link", "listbox", "menuitem", "menuitemcheckbox", "menuitemradio",
        "option", "radio", "searchbox", "slider", "spinbutton", "switch", "tab", "textbox", "treeitem"]);
    const landmarks = new Set(["dialog", "alertdialog", "alert", "status", "heading", "image", "img", "progressbar", "meter"]);
    const root = document.documentElement;
    const rect = ({ left, top, right, bottom }) => ({ x: left, y: top, width: right - left, height: bottom - top });
    const around = (element) => element.assignedSlot ?? element.parentElement ?? element.getRootNode().host ?? null;

    // Within everything around it that cuts it off; the window's edges come later, with the frame's place.
    const visible = (element, box) => {
        let { left, top, right, bottom } = box;
        let fixed = getComputedStyle(element).position === "fixed";
        for (let at = around(element); at && at !== document.body && at !== root && !fixed; at = around(at)) {
            const style = getComputedStyle(at);
            fixed = style.position === "fixed";
            if (style.overflowX === "visible" && style.overflowY === "visible") continue;
            const edge = at.getBoundingClientRect();
            [left, top] = [Math.max(left, edge.left), Math.max(top, edge.top)];
            [right, bottom] = [Math.min(right, edge.right), Math.min(bottom, edge.bottom)];
        }
        [left, top] = [Math.max(left, 0), Math.max(top, 0)];
        [right, bottom] = [Math.min(right, innerWidth), Math.min(bottom, innerHeight)];
        return right - left >= 1 && bottom - top >= 1 ? rect({ left, top, right, bottom }) : null;
    };

    const only = (selector) => { try { return document.querySelectorAll(selector).length === 1; } catch { return false; } };
    // From the closest id down, by place among siblings of a kind. In a shadow root, its host's: a selector doesn't go in.
    const selectorOf = (element) => {
        while (element.getRootNode() instanceof ShadowRoot) element = element.getRootNode().host;
        const steps = [];
        for (let at = element; at && at !== root; at = at.parentElement) {
            const id = at.id && "#" + CSS.escape(at.id);
            if (id && only(id)) { steps.unshift(id); break; }
            const same = [...(at.parentElement?.children ?? [])].filter((other) => other.localName === at.localName);
            const tag = CSS.escape(at.localName);
            steps.unshift(same.length > 1 ? tag + ":nth-of-type(" + (same.indexOf(at) + 1) + ")" : tag);
        }
        return steps.join(" > ") || "html";
    };

    const valueOf = (element, role) => {
        if (element instanceof HTMLInputElement) {
            if (["checkbox", "radio"].includes(element.type)) return element.indeterminate ? "mixed" : element.checked ? "checked" : "unchecked";
            if (["button", "submit", "reset", "image", "hidden"].includes(element.type)) return undefined;
            if (element.type === "password") return element.value ? "(" + element.value.length + " characters)" : undefined;
            if (element.type === "file") return line([...element.files].map((file) => file.name).join(", "));
            return line(element.value);
        }
        if (element instanceof HTMLTextAreaElement) return line(element.value);
        // Its list is never drawn, so its options are said here.
        if (element instanceof HTMLSelectElement) {
            const labels = (options) => [...options].map((option) => option.label.trim()).join(", ");
            return line(labels(element.selectedOptions) + " (of: " + labels(element.options) + ")");
        }
        if (element.isContentEditable && role === "textbox") return line(element.innerText);
        const checked = element.getAttribute("aria-checked") ?? element.getAttribute("aria-pressed");
        if (checked) return { true: "checked", false: "unchecked" }[checked] ?? line(checked);
        const now = element.getAttribute("aria-valuetext") ?? element.getAttribute("aria-valuenow");
        if (now) return line(now);
        const open = element.getAttribute("aria-expanded") ?? (element.localName === "summary" ? String(element.parentElement?.open === true) : null);
        return open === "true" ? "expanded" : open === "false" ? "collapsed" : undefined;
    };

    const elements = [];
    const focus = (() => {
        let at = document.activeElement;
        while (at?.shadowRoot?.activeElement) at = at.shadowRoot.activeElement;
        return at;
    })();
    const inline = (element) => getComputedStyle(element).display.startsWith("inline");
    const words = (nodes) => line([...nodes].filter((node) => node.nodeType === 3).map((node) => node.data).join(" "));

    // said: the words around it already have its own.
    const read = (element, said) => {
        if (elements.length >= most) return;
        if (["script", "style", "template", "noscript", "head"].includes(element.localName)) return;
        if (element.inert || element.getAttribute("aria-hidden") === "true") return;
        const style = getComputedStyle(element);
        if (style.display === "none") return;
        const box = element.getBoundingClientRect();
        const drawn = style.visibility === "visible" && box.width >= 1 && box.height >= 1;
        const role = line(element.computedRole, 40);
        const known = role && !["generic", "none", "presentation", "paragraph"].includes(role) ? role : undefined;
        const usable = controls.has(role) || element.isContentEditable && !element.parentElement?.isContentEditable
            || element.tabIndex >= 0 && element.hasAttribute("tabindex");
        const name = line(element.computedName);
        const own = words(element.childNodes);
        const flows = own && [...element.children].every(inline);
        const listed = drawn && (usable || (landmarks.has(role) && name) || (own && !said));
        if (listed) {
            elements.push({
                tag: element.localName.slice(0, 40), selector: selectorOf(element), role: known, name,
                value: valueOf(element, role),
                test_id: line(element.dataset?.testid ?? element.dataset?.testId ?? element.dataset?.test),
                text: usable && role === "textbox" ? undefined : flows || usable ? line(element.innerText) : own,
                box: rect(box), visible: visible(element, box), focused: element === focus && element !== document.body,
                selected: element.getAttribute("aria-selected") === "true" || !!(element.getAttribute("aria-current") ?? "false").replace("false", ""),
                enabled: !element.matches(":disabled") && element.getAttribute("aria-disabled") !== "true",
            });
        }
        if (element.localName === "svg" || element.localName === "select") return;
        const inside = said || (listed && (flows || controls.has(role) || role === "heading"));
        for (const child of (element.shadowRoot ?? element).children) read(child, inside);
        if (element.localName === "slot") for (const child of element.assignedElements()) read(child, inside);
    };
    // Behind a modal dialog nothing can be used.
    const from = [...document.querySelectorAll(":modal")].at(-1) ?? document.body ?? root;
    // A document can be empty, without even a root.
    if (from) read(from, false);
    return { scroll: { x: scrollX, y: scrollY }, window: { width: innerWidth, height: innerHeight }, elements };
})()`

/** Where `frame`'s window is in the page's; none for one that isn't drawn, or is behind a modal dialog. */
async function placeOf(frame: Frame): Promise<Bounds | undefined> {
    const element = await frame.frameElement()
    const box = await element.boundingBox()
    if (!box) return undefined
    // The box has the border and the padding, which the frame's window is inside of. Nothing here gets a helper of the
    // compiler's: there's no named function in it.
    const inside = await element.evaluate((element) => {
        const { document, getComputedStyle } = globalThis as unknown as {
            document: { querySelectorAll(selector: string): Iterable<{ contains(element: unknown): boolean }> }
            getComputedStyle(element: unknown): { paddingLeft: string; paddingTop: string }
        }
        const modal = [...document.querySelectorAll(":modal")].at(-1)
        if (modal && !modal.contains(element)) return null
        const { clientLeft, clientTop } = element as unknown as { clientLeft: number; clientTop: number }
        const { paddingLeft, paddingTop } = getComputedStyle(element)
        return { x: clientLeft + parseFloat(paddingLeft), y: clientTop + parseFloat(paddingTop) }
    })
    return inside ? { ...box, x: box.x + inside.x, y: box.y + inside.y } : undefined
}

const moved = (bounds: Bounds, by: Point): Bounds => ({ ...bounds, x: bounds.x + by.x, y: bounds.y + by.y })

/** One frame's elements, with their places in the page: `at` is its window's corner in the page's window. */
export function shownOf(
    read: ReadFrame,
    at: Bounds | undefined,
    scroll: Point,
    screen: Shown["screen"],
): ShownElement[] {
    const corner = at ?? { x: 0, y: 0 }
    return read.elements.map(({ box, visible, focused, selected, enabled, ...named }) => {
        const drawn = visible && visiblePart(moved(visible, corner), screen)
        return {
            target: { kind: "element", on: "page", ...named, bounds: moved(moved(box, corner), scroll) },
            visible: drawn ?? undefined,
            focused,
            selected,
            enabled,
        }
    })
}

/** What's on the page. */
export async function readPage(page: Page): Promise<Shown> {
    const main = (await page.mainFrame().evaluate(SCRIPT)) as ReadFrame
    const elements = shownOf(main, undefined, main.scroll, main.window)
    for (const frame of page.frames()) {
        if (frame === page.mainFrame()) continue
        // A frame may go while it's read, and one nobody sees has nothing to list.
        const at = await placeOf(frame).catch(() => undefined)
        if (!at || !visiblePart(at, main.window)) continue
        const read = (await frame.evaluate(SCRIPT).catch(() => undefined)) as ReadFrame | undefined
        if (read) elements.push(...shownOf(read, at, main.scroll, main.window))
    }
    return { screen: main.window, origin: main.scroll, listing: { kind: "listed", elements } }
}
