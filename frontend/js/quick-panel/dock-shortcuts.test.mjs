import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The Dock of the Workbench (0.31.24): `Alt+1` … `Alt+9` open the card at that number from
// the left, as clicking it does, and while Alt is held each of the first nine wears its
// number. The cards a narrow window folds into the overflow are out of the count.
const panel = installPanel();
const view = await import("./view.js");
const {CELL, dockPlace} = await import("./layout.js");
const {DOCK_ICON, DOCK_ICON_GAP} = await import("./density.js");

const dock = panel.byId.get("dock");
const overflow = panel.byId.get("overflow");
const row = dock.parentElement;
const cardsOf = (count, places = index => dockPlace(index)) => Array.from({length: count}, (_, index) => ({
    id: index + 1, title: `Card ${index + 1}`, span: {w: 1, h: 1}, place: places(index)}));
const layout = cards => ({columns: 10, rows: 7, groups: [], cards, bindings: {},
    workspaces: [{id: 1, title: "默认", columns: 10, rows: 7}]});
const draw = cards => view.render(layout(cards), false, new Set(), new Set(), null);
/** Room for `slots` cards of the Dock at the small tier's pitch (36 + 16 px), and the row's two pixels. */
const roomFor = slots => { row.clientWidth = slots * (CELL * DOCK_ICON + DOCK_ICON_GAP) + 2; };
const shown = area => [...area.children].map(slot => slot.firstElementChild);
const hints = control => control.children.filter(node => node.classList.contains("kbd-hint"));
/** The id of the card `key` under Alt asks for, or none. */
const alt = (key, fields = {}) => view.dockShortcut({key, altKey: true, ...fields})?.id ?? null;

test("from the left, each of the first nine cards wears the number that opens it while Alt is held, and says the shortcut where assistive technology reads", () => {
    roomFor(12);
    draw(cardsOf(11));
    assert.equal(dock.children.length, 11, "they all fit");
    const worn = shown(dock).map((control, index) => [
        hints(control).map(node => node.textContent), control.getAttribute("aria-keyshortcuts"),
        hints(control).every(node => node.classList.contains("kbd") && node.getAttribute("aria-hidden") === "true"),
        control.children[1].classList.contains("qp-card-name"),
    ]);
    assert.deepEqual(worn.slice(0, 9), Array.from({length: 9}, (_, index) => [[String(index + 1)], `Alt+${index + 1}`, true, true]),
        "one keycap, shown by the stylesheet under the root's Alt mark and not read out a second time; the card's own parts keep their places");
    assert.deepEqual(worn.slice(9), [[[], null, true, true], [[], null, true, true]], "the tenth card on has no number to wear");
});

test("the count is of what the row shows: cards folded into the overflow are out of it, and those left keep their numbers", () => {
    roomFor(4);
    draw(cardsOf(5));
    assert.deepEqual([dock.children.map(slot => slot.dataset.index), overflow.children.map(slot => slot.dataset.index)],
        [["0", "1", "2"], ["3", "4"]], "three cards and the overflow's button");
    assert.deepEqual([alt("1"), alt("3"), alt("4")], [1, 3, null]);
    assert.deepEqual(shown(overflow).map(control => hints(control).length), [0, 0]);
    roomFor(5);
    draw(cardsOf(5));
    assert.deepEqual([alt("4"), alt("5"), alt("6")], [4, 5, null], "widened, the fourth and fifth are reached");
    // Dock places with room left between them are counted as they stand, from the left.
    roomFor(8);
    draw(cardsOf(3, index => dockPlace([0, 3, 7][index])));
    assert.deepEqual([alt("1"), alt("2"), alt("3"), alt("4")], [1, 2, 3, null]);
});

test("the key is the Dock's only under Alt alone, and only while a card sits at that number", () => {
    roomFor(3);
    draw(cardsOf(3));
    const kept = [["without Alt", {altKey: false}], ["with Ctrl", {ctrlKey: true}], ["with Shift", {shiftKey: true}],
        ["with Meta", {metaKey: true}], ["Tab, which switches workspaces", {key: "Tab"}], ["a letter", {key: "a"}],
        ["zero", {key: "0"}]];
    for (const [what, event] of kept) assert.equal(alt("1", event), null, what);
    // Nothing in the Dock, nothing read: nothing for a number to open.
    draw([]);
    assert.equal(alt("1"), null);
    view.render(null, false, new Set(), new Set(), null);
    assert.deepEqual([dock.children.length, alt("1"), alt("9")], [0, null, null]);
});

test("drawn again, each card wears its number once; a workspace switch leaves the Dock's nodes as they are", () => {
    roomFor(4);
    draw(cardsOf(4));
    const before = shown(dock);
    // A workspace switch redraws the grid only: the Dock's nodes, and what they wear, stay.
    view.render(layout(cardsOf(4)), false, new Set(), new Set(), null, 1, true);
    assert.deepEqual(shown(dock), before);
    assert.deepEqual(before.map(control => hints(control).length), [1, 1, 1, 1]);
    // The whole board drawn again: new nodes, one number each.
    draw(cardsOf(4));
    assert.deepEqual(shown(dock).map(control => hints(control).map(node => node.textContent)), [["1"], ["2"], ["3"], ["4"]]);
});

test("the stylesheet shows the numbers only while Alt is held, on the icon's corner at every tier, and the right column wears none", () => {
    const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
    // The workbench's page brings the keycap in, and nothing shows until the root says Alt is held.
    assert.match(read("../../css/entries/quick-panel.css"), /components\/kbd\.css/);
    const kbd = read("../../css/components/kbd.css");
    const badge = kbd.match(/\.kbd\.kbd-hint \{[^}]*\}/s)[0];
    assert.match(badge, /visibility:\s*hidden;[^}]*pointer-events:\s*none;/s, "out of the way of the pointer");
    assert.match(kbd, /:root\[data-alt-down\] \.kbd-hint \{ visibility: visible; \}/);
    // Nothing fades: a transparent window at a fractional scale is not given a layer to seam.
    assert.doesNotMatch(badge, /opacity|transition/);
    const sheet = read("../../css/views/quick-panel.css");
    // The card is what its badge hangs in, and shows it outside its own box;
    assert.match(sheet, /#dock \.qp-dock-slot \.qp-card \{[^}]*position: relative;[^}]*overflow: visible;/s);
    // the badge sits on the icon's bottom right corner, by the tier's own icon size, and
    // finds its showing and its fading nowhere but the keycap's own rule.
    const corner = sheet.match(/#dock \.qp-card \.kbd-hint \{([^}]*)\}/s)?.[1];
    assert.deepEqual(corner?.trim().split("\n").map(line => line.trim()), [
        "right: calc(50% - var(--qp-dock-icon) / 2);", "bottom: calc(50% - var(--qp-dock-icon) / 2);",
    ]);
    // The right column's tabs are back to being chosen by click and by Tab alone.
    const sidebar = read("../../css/views/quick-panel-sidebar.css");
    assert.doesNotMatch(sidebar, /kbd-hint|aria-keyshortcuts|sidebar-toggle \{ position: relative;/);
    assert.match(sidebar, /\.qp-sidebar-tabs button \{ flex: 1;/);
});

test("the entry module asks for the marks only while the workbench may act on them, routes the keys to the Dock, and clears the marks once it is hidden", () => {
    const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
    const entry = read("./main.js");
    assert.match(entry, /import \{markHeldModifiers, reportHeldModifiers\} from "\.\.\/shared\/key-hints\.js";/);
    // Not while there is no session, something has the panel, a field is being typed in, or an input method is composing.
    assert.match(entry, /const altKeysAvailable = \(\) => !layerOpen\(\) && !panelMenu\?\.isOpen\(\);/);
    assert.match(entry, /markHeldModifiers\(window, document\.documentElement, \{\s*alt: true,\s*accept: event => !!epoch && altKeysAvailable\(\) && !typing\(event\) && !event\.isComposing && event\.keyCode !== 229,?\s*\}\);/);
    // The same gate is on the key itself, and the card it names opens as a click opens it.
    assert.match(entry, /const dockCard = altKeysAvailable\(\) && !typing\(event\) && view\.dockShortcut\(event\);\s*if \(dockCard\) \{\s*event\.preventDefault\(\);\s*void activate\(dockCard\);\s*return;\s*\}/);
    const dismiss = entry.slice(entry.indexOf("function dismiss()"));
    assert.match(dismiss.slice(0, dismiss.indexOf("epoch = 0;")), /forgetAlt\(\);/,
        "hidden with Alt still marked, the marks would be there when the window is shown again");
    // The right column keeps no number of its own: its tabs are still stepped through by Tab.
    assert.doesNotMatch(entry, /sidebarKeysAvailable|sidebar\.shortcut/);
    assert.doesNotMatch(read("./sidebar.js"), /altKey|kbd-hint|aria-keyshortcuts/);
    assert.match(entry, /if \(event\.target\.closest\?\.\("#sidebar"\)\) sidebar\.stepTab\(event\.shiftKey \? -1 : 1\);/);
});
