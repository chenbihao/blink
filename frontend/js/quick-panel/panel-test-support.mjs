// A DOM just large enough to load the real view, popover, drag and folders
// modules, and to drive them with pointer, focus and popover events. It is not
// a browser: layout never happens, so a test gives an element its rect.
//
// Selectors understand what these modules use: tag names, #ids, .classes,
// [attributes] and [attributes="values"], with descent and comma alternatives.

import {CELL} from "./layout.js";

const ROOTS = new Set();
const DOCUMENT_LISTENERS = new Map();

const camel = name => name.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());
const dashed = name => name.replace(/[A-Z]/g, letter => "-" + letter.toLowerCase());

function compound(node, part) {
    return [...part.matchAll(/[a-z][\w-]*|#[\w-]+|\.[\w-]+|\[[^\]]+]/g)].every(([token]) => {
        if (token[0] === "#") return node.attributes.get("id") === token.slice(1);
        if (token[0] === ".") return node.classes.has(token.slice(1));
        if (token[0] === "[") {
            const [name, value] = token.slice(1, -1).split("=");
            return value === undefined ? node.attributes.has(name)
                : node.attributes.get(name) === value.replace(/^"|"$/g, "");
        }
        return node.tagName === token.toUpperCase();
    });
}

function matches(node, selector) {
    return selector.split(",").some(alternative => {
        const parts = alternative.trim().split(/\s+/);
        if (!compound(node, parts.pop())) return false;
        let above = node;
        while (parts.length) {
            const part = parts.pop();
            do above = above.parentElement; while (above && !compound(above, part));
            if (!above) return false;
        }
        return true;
    });
}

const event = (target, fields) => ({
    target, defaultPrevented: false,
    preventDefault() { this.defaultPrevented = true; },
    stopPropagation() {},
    stopImmediatePropagation() {},
    ...fields,
});

export class Element {
    constructor(tag = "div") {
        this.tagName = tag.toUpperCase();
        this.children = [];
        this.parentElement = null;
        this.attributes = new Map();
        this.classes = new Set();
        this.handlers = new Map();
        this.style = {setProperty(name, value) { this[name] = value; }};
        this.box = {left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0};
        this.textContent = "";
        this.hidden = false;
        this.tabIndex = 0;
        this.shown = false;
        // A <dialog>: `open` once it is shown, as the page reads it.
        this.open = false;
    }

    // `data-*` attributes are one store, read and written either way.
    get dataset() {
        return new Proxy({}, {
            get: (_, key) => this.attributes.get("data-" + dashed(key)),
            set: (_, key, value) => { this.attributes.set("data-" + dashed(key), String(value)); return true; },
            has: (_, key) => this.attributes.has("data-" + dashed(key)),
            deleteProperty: (_, key) => {
                this.attributes.delete("data-" + dashed(key));
                return true;
            },
        });
    }

    get className() { return [...this.classes].join(" "); }
    set className(value) { this.classes = new Set(value.split(/\s+/).filter(Boolean)); }
    get classList() {
        const classes = this.classes;
        return {
            add: (...names) => names.forEach(name => classes.add(name)),
            remove: (...names) => names.forEach(name => classes.delete(name)),
            contains: name => classes.has(name),
            toggle(name, force) {
                const on = force === undefined ? !classes.has(name) : force;
                if (on) classes.add(name); else classes.delete(name);
                return on;
            },
        };
    }

    get firstElementChild() { return this.children[0] ?? null; }
    get lastElementChild() { return this.children.at(-1) ?? null; }
    get valueAsNumber() { return this.value === "" ? NaN : Number(this.value); }
    get offsetWidth() { return this.box.width; }
    get isConnected() {
        let top = this;
        while (top.parentElement) top = top.parentElement;
        return ROOTS.has(top);
    }

    setAttribute(name, value) {
        this.attributes.set(name, String(value));
        if (name === "class") this.className = String(value);
    }
    getAttribute(name) { return this.attributes.get(name) ?? null; }
    removeAttribute(name) { this.attributes.delete(name); }
    hasAttribute(name) { return this.attributes.has(name); }
    toggleAttribute(name, force) {
        const on = force === undefined ? !this.attributes.has(name) : force;
        if (on) this.attributes.set(name, ""); else this.attributes.delete(name);
        return on;
    }

    append(...nodes) {
        for (const node of nodes) {
            node.remove();
            node.parentElement = this;
            this.children.push(node);
        }
    }
    prepend(...nodes) {
        for (let i = nodes.length - 1; i >= 0; i--) {
            const node = nodes[i];
            node.remove();
            node.parentElement = this;
            this.children.unshift(node);
        }
    }
    appendChild(node) { this.append(node); return node; }
    replaceChildren(...nodes) {
        for (const child of this.children) child.parentElement = null;
        this.children = [];
        this.append(...nodes);
    }
    remove() {
        const parent = this.parentElement;
        if (!parent) return;
        parent.children = parent.children.filter(child => child !== this);
        this.parentElement = null;
    }
    contains(node) {
        for (let at = node; at; at = at.parentElement) if (at === this) return true;
        return false;
    }

    addEventListener(type, listener) {
        if (!this.handlers.has(type)) this.handlers.set(type, []);
        this.handlers.get(type).push(listener);
    }
    /** Call the listeners of `type` on the element and on what contains it, as a bubbling event does. */
    emit(type, fields = {}) {
        // An `on<type>` property set on the element is a listener of its own, as on a page.
        this["on" + type]?.(event(this, fields));
        const listeners = [];
        for (let node = this; node; node = node.parentElement) listeners.push(...(node.handlers.get(type) ?? []));
        listeners.push(...(DOCUMENT_LISTENERS.get(type) ?? []));
        for (const listener of listeners) listener(event(this, fields));
    }

    matches(selector) { return selector === ":popover-open" ? this.shown : matches(this, selector); }
    closest(selector) {
        for (let node = this; node; node = node.parentElement) if (node.matches(selector)) return node;
        return null;
    }
    /** Descendants in document order. */
    querySelectorAll(selector) {
        const found = [];
        const descend = node => {
            for (const child of node.children) {
                if (child.matches(selector)) found.push(child);
                descend(child);
            }
        };
        descend(this);
        return found;
    }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }

    getBoundingClientRect() { return this.box; }
    getClientRects() { return [this.box]; }

    setPointerCapture(id) { (this.captured ??= new Set()).add(id); }
    hasPointerCapture(id) { return !!this.captured?.has(id); }
    releasePointerCapture(id) { this.captured?.delete(id); }

    /** Focus moves here: what is left gets `focusout`, this gets `focusin`. */
    focus() {
        const previous = globalThis.document.activeElement;
        if (previous === this) return;
        globalThis.document.activeElement = this;
        if (previous instanceof Element) previous.emit("focusout", {relatedTarget: this});
        this.emit("focusin", {relatedTarget: previous});
    }

    showPopover() { this.shown = true; this.emit("toggle", {newState: "open"}); }
    hidePopover() {
        if (!this.shown) return;
        this.shown = false;
        this.emit("toggle", {newState: "closed"});
    }

    showModal() { this.open = true; }
    close() {
        this.open = false;
        this.emit("close");
    }
    select() {}

    scrollIntoView() {}
    scrollBy() {}
}

/** The elements the panel's modules look up by id, laid out as the page has them. */
function page() {
    const root = new Element("html");
    ROOTS.add(root);
    const body = new Element("body");
    body.classList.add("qp-window");
    root.append(body);
    const byId = new Map();
    const element = (id, tag = "div", parent = body) => {
        const node = new Element(tag);
        if (id) {
            node.id = id;
            node.setAttribute("id", id);
            byId.set(id, node);
        }
        parent.append(node);
        return node;
    };
    // `label` is the name of what is rested on (name-label.js): a manual popover, closed until drawn.
    for (const id of ["workspace", "grid", "dock", "overflow", "more", "options", "options-button", "options-add",
        "lock", "title", "close", "keep-on-top", "hide-on-blur", "match", "label"]) {
        element(id);
    }
    element("group", "button", byId.get("options"));
    element("title-text", "span", byId.get("title"));
    // The density tiers of the options menu.
    element("density-label", "span");
    const density = element("density");
    for (const tier of ["small", "medium", "large"]) {
        element(`density-${tier}`, "button", density).setAttribute("data-density", tier);
    }
    // The notice at the foot of the panel, with the button that closes it when it has one.
    const feedback = element("feedback");
    element("status", "span", feedback);
    element("status-actions", "div", feedback);
    element("dismiss-status", "button", feedback);
    // The strip above the layout while it cannot be worked on.
    const recovery = element("recovery");
    element("recovery-message", "span", recovery);
    element("recovery-restore", "button", recovery);
    const popover = element("popover");
    for (const part of ["title", "body", "actions", "message", "form"]) element(`popover-${part}`, "div", popover);
    // The center dialog, and the input an inline rename types into.
    const dialog = element("dialog", "dialog");
    const form = element("form", "form", dialog);
    element("dialog-title", "h2", form);
    element("dialog-body", "div", form);
    element("dialog-message", "p", form);
    element("dialog-actions", "div", form);
    element("inline-input", "input");
    // The right column and the previews of what is in it, under the panel's content as
    // the page has them (quick-panel.html). An image has what can be done with it in
    // its title bar and what went wrong with it under the picture; a note has its text.
    // Both start out hidden.
    const content = new Element("main");
    content.classList.add("qp-content");
    body.append(content);
    const column = element("sidebar", "aside", content);
    const columnTabs = element("sidebar-tabs", "div", column);
    element("sidebar-images", "button", columnTabs);
    element("sidebar-notes", "button", columnTabs);
    element("sidebar-scroll", "div", column);
    element("sidebar-toggle", "button");
    const parts = {image: ["actions", "close", "frame", "failure"], note: ["close", "body"]};
    for (const [kind, names] of Object.entries(parts)) {
        const pane = element(`${kind}-preview`, "section", content);
        pane.classList.add("qp-preview-pane");
        pane.hidden = true;
        const header = element("", "header", pane);
        element(`preview-${kind}-title`, "strong", header);
        for (const name of names) {
            const part = element(`preview-${kind}-${name}`, name === "close" ? "button" : "div",
                name === "title" || ["actions", "close"].includes(name) ? header : pane);
            if (name === "failure") part.hidden = true;
        }
    }
    return {root, body, byId, popover, content};
}

/**
 * Install the DOM the panel's modules need and return its elements. Call it
 * before importing them: they look their elements up as they load.
 */
export function installPanel() {
    const {root, body, byId, content} = page();
    const document = {
        body,
        documentElement: root,
        activeElement: body,
        /** What `elementFromPoint` gives, until a test changes it. */
        under: null,
        getElementById: id => byId.get(id) ?? null,
        createElement: tag => new Element(tag),
        createElementNS: (_, tag) => new Element(tag),
        querySelector: selector => body.querySelector(selector),
        querySelectorAll: selector => body.querySelectorAll(selector),
        elementFromPoint() { return this.under; },
        addEventListener(type, listener) {
            if (!DOCUMENT_LISTENERS.has(type)) DOCUMENT_LISTENERS.set(type, []);
            DOCUMENT_LISTENERS.get(type).push(listener);
        },
        /** Send an event to the listeners the document has, as a real one reaches them. */
        fire(type, fields = {}) {
            for (const listener of DOCUMENT_LISTENERS.get(type) ?? []) listener(event(fields.target ?? body, fields));
        },
    };
    Object.assign(globalThis, {
        document, Element,
        Image: class extends Element { constructor() { super("img"); } },
        // An <option> of a <select>: its text, and the value it stands for.
        Option: class extends Element {
            constructor(text, value) {
                super("option");
                this.textContent = text;
                this.value = value;
            }
        },
        window: globalThis, innerWidth: 1280, innerHeight: 800, devicePixelRatio: 1,
        // What the panel listens for on the window itself (a resize): nothing reaches it here.
        addEventListener() {},
        requestAnimationFrame: () => 0,
        cancelAnimationFrame: () => {},
    });
    const grid = byId.get("grid"), workspace = byId.get("workspace");
    // A 13×9 viewport with the grid at its origin, and nothing where the dock row is.
    const viewport = {x: 0, y: 0, left: 0, top: 0, right: 13 * CELL, bottom: 9 * CELL, width: 13 * CELL, height: 9 * CELL};
    workspace.box = viewport;
    Object.assign(workspace, {clientWidth: viewport.width, clientHeight: viewport.height, scrollLeft: 0, scrollTop: 0});
    grid.box = viewport;
    return {body, byId, grid, workspace, popover: byId.get("popover"), content};
}

/**
 * Stand in for `<img>`: setting `src` only asks for a picture, and a test
 * answers each one by `answer(image, width, height)` or `fail(image)`.
 */
export function standInImages() {
    const asked = [];
    globalThis.Image = class extends Element {
        set src(value) { this.asked = value; asked.push(this); }
        get src() { return this.asked; }
    };
    return {
        asked,
        answer(image, width = 640, height = 480) {
            image.naturalWidth = width;
            image.naturalHeight = height;
            image.onload?.();
        },
        fail(image) { image.onerror?.(); },
    };
}
