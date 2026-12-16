import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The column tabs of the Workbench (0.31.10): `Alt+1` and `Alt+2` choose a column as
// clicking its tab does, and while Alt is held each tab wears its number. The host
// behind the column is a recording stand-in.
const panel = installPanel();
// The right column of the panel, and the previews of what is in it, as the page has them.
const aside = panel.byId.get("sidebar");
const imagesTab = panel.byId.get("sidebar-images");
const notesTab = panel.byId.get("sidebar-notes");
const list = panel.byId.get("sidebar-scroll");
const toggle = panel.byId.get("sidebar-toggle");
const imagePane = panel.byId.get("image-preview");

const image = {id: 7, version: 3, width: 640, height: 480, saved_at: 1764573600000};
const notes = [{id: "a", title: "买菜", summary: "鸡蛋", color: "yellow", visible: true, revision: 1}];
const calls = [];
let epoch = 1;
globalThis.__TAURI__ = {core: {async invoke(command, args) {
    calls.push({command, args});
    switch (command) {
        case "quick_panel_sidebar":
            return {tab: "images", images: [image], visible_images: [], notes, revision: 1, blocked: false};
        case "quick_panel_image": return new Uint8Array([137, 80]);
        case "get_sticky_note": return {id: "a", content: "买菜\n鸡蛋", updated_at: 1};
        default: return null;
    }
}}, event: {listen() { return Promise.resolve(() => {}); }}};
// What the page has that the stand-in DOM does not.
Object.assign(globalThis, {
    addEventListener() {}, IntersectionObserver: class { observe() {} unobserve() {} disconnect() {} },
    CSS: {escape: value => String(value)},
});

const {createSidebar} = await import("./sidebar.js");

const sidebar = createSidebar({epoch: () => epoch});
const tab = () => notesTab.getAttribute("aria-pressed") === "true" ? "notes" : "images";
const focused = () => document.activeElement.getAttribute("id") ?? document.activeElement.dataset.sidebarItem;
const persisted = () => calls.filter(call => call.command === "quick_panel_sidebar_edit").map(call => call.args.edit);
const notesListed = () => [...list.querySelectorAll("[data-sidebar-item]")].filter(node => node.dataset.sidebarItem.startsWith("note:")).length;
const hints = control => control.children.filter(node => node.classList.contains("kbd-hint"));
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
/** The key event the page gives for Alt and `key`, over `target`: whether the column took it, and whether it was kept from the page. */
const alt = (key, target, fields = {}) => {
    const event = {key, altKey: true, target, prevented: false, preventDefault() { this.prevented = true; }, ...fields};
    return [sidebar.shortcut(event), event.prevented];
};
/** Open the workbench on whatever the host has. Each test starts on the images. */
async function open() {
    await sidebar.start(epoch);
    if (tab() !== "images") {
        imagesTab.emit("click");
        await settle();
    }
    calls.length = 0;
}

test("each tab wears the number that chooses it while Alt is held, and says the shortcut where assistive technology reads", async () => {
    await open();
    const worn = [imagesTab, notesTab].map(control => [
        hints(control).map(node => node.textContent), control.getAttribute("aria-keyshortcuts"),
        hints(control).every(node => node.classList.contains("kbd") && node.getAttribute("aria-hidden") === "true"),
    ]);
    assert.deepEqual(worn, [[["1"], "Alt+1", true], [["2"], "Alt+2", true]],
        "a keycap, shown by the stylesheet under the root's Alt mark, and not read out a second time");
    // Too narrow for the column, its tabs are out of sight in the drawer: both numbers hang
    // off the button that opens it.
    assert.deepEqual(hints(toggle).map(node => node.textContent), ["1", "2"]);
    // Drawn again — the language changed — each wears it once, and reads as before.
    sidebar.render(true);
    assert.deepEqual([imagesTab, notesTab, toggle].map(control => hints(control).length), [1, 1, 2]);
    assert.deepEqual([imagesTab.getAttribute("aria-label"), imagesTab.children[0].classList.contains("icon"), imagesTab.children[1].textContent],
        ["钉图", true, "钉图"]);
});

test("Alt+1 and Alt+2 choose a column as clicking its tab does: the same switch, kept as the one to open on, the preview on show let go, and the tab taking the keyboard", async () => {
    await open();
    list.querySelector('[data-sidebar-item="image:7"]').emit("click");
    await settle();
    assert.equal(imagePane.hidden, false, "an image's preview is on show");
    // The keyboard is in the layout, as it is between cards.
    panel.byId.get("workspace").focus();
    assert.deepEqual([alt("2", panel.byId.get("workspace")), tab(), focused(), imagePane.hidden, notesListed()],
        [[true, true], "notes", "sidebar-notes", true, 1]);
    // The workbench's own way of switching workspace is not involved.
    assert.deepEqual(calls.filter(call => call.command === "quick_panel_set_active_workspace"), []);
    await settle();
    assert.deepEqual(persisted(), [{kind: "tab", tab: "notes"}], "kept, as the tab to open on next time");

    assert.deepEqual([alt("1", notesTab), tab(), focused()], [[true, true], "images", "sidebar-images"]);
    await settle();
    assert.deepEqual(persisted(), [{kind: "tab", tab: "notes"}, {kind: "tab", tab: "images"}]);

    // The column already chosen: the tab still takes the keyboard, and nothing is written.
    calls.length = 0;
    panel.byId.get("workspace").focus();
    assert.deepEqual([alt("1", panel.byId.get("workspace")), focused(), persisted()], [[true, true], "sidebar-images", []]);
});

test("too narrow for the column beside the grid, the chosen column opens in the drawer, on its tab", async () => {
    await open();
    globalThis.innerWidth = 300;
    try {
        sidebar.measure();
        assert.deepEqual([aside.hidden, toggle.hidden, toggle.getAttribute("aria-expanded")], [true, false, "false"],
            "the column is put away behind its button");
        assert.deepEqual([alt("2", panel.byId.get("grid")), aside.hidden, toggle.getAttribute("aria-expanded"), tab(), focused()],
            [[true, true], false, "true", "notes", "sidebar-notes"]);
        // The drawer was closed with Escape, on the column it still shows: the key opens it on
        // that tab, and nothing is written.
        assert.deepEqual([sidebar.escape(), aside.hidden, focused()], [true, true, "sidebar-toggle"]);
        calls.length = 0;
        assert.deepEqual([alt("2", toggle), aside.hidden, focused(), persisted()], [[true, true], false, "sidebar-notes", []]);
    } finally {
        globalThis.innerWidth = 1280;
        sidebar.measure();
    }
});

test("a field the user is typing in keeps the key; so does any other modifier, and any other key", async () => {
    await open();
    const field = document.createElement("input");
    list.append(field);
    const grid = panel.byId.get("grid");
    try {
        const kept = [
            ["in a field", {key: "2", target: field}],
            ["with Ctrl", {key: "2", ctrlKey: true}],
            ["with Shift", {key: "2", shiftKey: true}],
            ["with Meta", {key: "2", metaKey: true}],
            ["another number", {key: "3"}],
            ["without Alt", {key: "1", altKey: false}],
            ["Tab, which switches workspaces", {key: "Tab"}],
        ];
        for (const [what, event] of kept) {
            const sent = {altKey: true, target: grid, prevented: false, preventDefault() { this.prevented = true; }, ...event};
            assert.deepEqual([sidebar.shortcut(sent), sent.prevented, tab()], [false, false, "images"], what);
        }
    } finally {
        field.remove();
    }
    // Alt with the number is the column's, whoever in the workbench has the keyboard.
    assert.deepEqual([alt("2", notesTab), tab()], [[true, true], "notes"]);
});

test("the stylesheet shows the numbers only while Alt is held, and by the drawer's button only while the drawer is closed", () => {
    const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
    // The workbench's page brings the keycap in, and nothing shows until the root says Alt is held.
    assert.match(read("../../css/entries/quick-panel.css"), /components\/kbd\.css/);
    const kbd = read("../../css/components/kbd.css");
    assert.match(kbd, /\.kbd\.kbd-hint \{[^}]*visibility:\s*hidden;[^}]*pointer-events:\s*none;/s, "out of the way of the pointer");
    assert.match(kbd, /:root\[data-alt-down\] \.kbd-hint \{ visibility: visible; \}/);
    // Nothing fades: a transparent window at a fractional scale is not given a layer to seam.
    assert.doesNotMatch(kbd.match(/\.kbd\.kbd-hint \{[^}]*\}/s)[0], /opacity|transition/);
    // Under the drawer's button, in the room the toolbar keeps below it — not over the
    // button beside it — the two numbers sit side by side, until the drawer is open.
    const sheet = read("../../css/views/quick-panel-sidebar.css");
    assert.match(sheet, /#sidebar-toggle \{ position: relative; \}/);
    assert.match(sheet, /#sidebar-toggle \.kbd-hint \{ right: auto; bottom: auto; top: calc\(100% - 1px\); left: 3px; \}/);
    assert.match(sheet, /#sidebar-toggle \.kbd-hint \+ \.kbd-hint \{ left: 16px; \}/);
    assert.match(sheet, /\.qp-window #sidebar-toggle\[aria-expanded="true"\] \.kbd-hint \{ display: none; \}/);
    assert.match(sheet, /\.qp-sidebar-tabs button \{ position: relative;/, "each tab is what its badge hangs in");
});

test("the entry module asks for the marks only while the workbench may act on them, routes the keys to the column, and clears the marks once it is hidden", () => {
    const entry = readFileSync(new URL("./main.js", import.meta.url), "utf8");
    assert.match(entry, /import \{markHeldModifiers\} from "\.\.\/shared\/key-hints\.js";/);
    // Not while there is no session, something has the panel, a field is being typed in, or an input method is composing.
    assert.match(entry, /const sidebarKeysAvailable = \(\) => !layerOpen\(\) && !panelMenu\?\.isOpen\(\);/);
    assert.match(entry, /markHeldModifiers\(window, document\.documentElement, \{\s*alt: true,\s*accept: event => !!epoch && sidebarKeysAvailable\(\) && !typing\(event\) && !event\.isComposing && event\.keyCode !== 229,?\s*\}\);/);
    // The same gate is on the key itself; a dialog, a popover or an edit keeps the keyboard.
    assert.match(entry, /if \(sidebarKeysAvailable\(\) && sidebar\.shortcut\(event\)\) return;/);
    const dismiss = entry.slice(entry.indexOf("function dismiss()"));
    assert.match(dismiss.slice(0, dismiss.indexOf("epoch = 0;")), /forgetAlt\(\);/,
        "hidden with Alt still marked, the marks would be there when the window is shown again");
    // A card and the preview showing it — an image's or a note's — are routed the same way.
    assert.match(entry, /closest\("#sidebar, \.qp-preview-pane"\)/);
});
