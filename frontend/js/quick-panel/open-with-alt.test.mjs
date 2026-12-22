import assert from "node:assert/strict";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The Workbench opened with Alt still down from the key that opened it (Alt+W, 0.31.24): that
// keydown was the main window's page's, so the host says Alt is held as it hands the keyboard
// over — `showQuickPanel(session, intent, {altDown})` — and the Dock's numbers are on show
// from the first frame. The real entry module stands in for itself; the host behind it records.
test("opened with Alt still held, the Dock's numbers are on show at once, and go when Alt is released, when the keyboard leaves, or when a key says Alt is up", async () => {
    const {grid} = installPanel();
    const layout = {
        revision: 1, columns: 10, rows: 7, locked: false, groups: [],
        workspaces: [{id: 1, title: "默认", columns: 10, rows: 7}],
        cards: [1, 2].map(id => ({id, title: "Card " + id, span: {w: 1, h: 1}, place: {kind: "dock", index: id - 1}})),
        bindings: {1: {kind: "web", url: "https://example.test/1"}, 2: {kind: "web", url: "https://example.test/2"}}, sync: {},
    };
    const opens = [];
    const heard = new Map();
    // What the page hears on the window itself, kept so that a test can send it.
    globalThis.addEventListener = (type, handler) => {
        if (!heard.has(type)) heard.set(type, []);
        heard.get(type).push(handler);
    };
    document.hasFocus = () => true;
    window.fetch = async () => ({ok: true, text: async () => ""});
    document.body.insertAdjacentHTML = () => {};
    window.ResizeObserver = class { observe() {} };
    window.matchMedia = () => ({addEventListener() {}});
    window.__TAURI__ = {event: {listen: async () => {}}, core: {invoke: async (command, args) => {
        if (command === "quick_panel_snapshot") return {layout};
        if (command === "quick_panel_sidebar") return {images: [], notes: [], visible_images: []};
        if (command === "quick_panel_open") opens.push(args.id);
        return {};
    }}};
    const view = await import("./view.js");
    view.dock.parentElement.clientWidth = 400;
    await import("./main.js");
    const settle = () => new Promise(resolve => setImmediate(resolve));
    const root = document.documentElement;
    const mark = () => root.dataset.altDown;
    const onWindow = (type, fields = {}) => {
        for (const handler of heard.get(type) ?? []) handler({preventDefault() {}, ...fields});
    };
    const press = fields => document.fire("keydown", {target: grid, ...fields});

    await window.showQuickPanel(1, null, {altDown: true});
    assert.equal(mark(), "true", "said by the host as the panel is shown");
    // Held on: a number opens its card there and then, and the mark stays for the next one.
    press({key: "2", altKey: true});
    await settle();
    assert.deepEqual([mark(), opens], ["true", [2]], "Alt down in another page's keydown is this page's Alt+2 all the same");

    // Alt released: the page has the keyboard, so its keyup ends the marks.
    onWindow("keyup", {key: "Alt"});
    assert.equal(mark(), undefined);

    // Released between the host's reading and the page's hearing of it: no keyup comes for
    // it, and the next key event says Alt is not down.
    await window.showQuickPanel(2, null, {altDown: true});
    assert.equal(mark(), "true");
    onWindow("keydown", {key: "a"});
    assert.equal(mark(), undefined);

    // The keyboard gone elsewhere with Alt still down: no keyup will reach this page.
    await window.showQuickPanel(3, null, {altDown: true});
    onWindow("blur");
    assert.equal(mark(), undefined);

    // Hidden with Alt still marked: the marks would be there when the panel is shown again.
    await window.showQuickPanel(4, null, {altDown: true});
    window.hideQuickPanel();
    assert.equal(mark(), undefined);

    // Opened with Alt up — from the tray, or once it was let go — nothing is marked; the host
    // not saying at all is the same as its saying nothing is held.
    await window.showQuickPanel(5, null, {altDown: false});
    assert.equal(mark(), undefined);
    await window.showQuickPanel(6);
    assert.equal(mark(), undefined);
});
