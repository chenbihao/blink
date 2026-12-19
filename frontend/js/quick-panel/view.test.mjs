import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

installPanel();
const view = await import("./view.js");
const {tr} = await import("./strings.js");

const byId = id => document.getElementById(id);
const empty = {columns: 10, rows: 7, groups: [], cards: [], bindings: {}, workspaces: [{id: 1, title: "默认", columns: 10, rows: 7}]};
const draw = (layout, locked = false) => view.render(layout, locked, new Set(), new Set(), null);
const card = (id, place) => ({id, title: "微信", span: {w: 1, h: 1}, place});
const cell = (x, y) => ({kind: "grid", workspace: 1, group: null, x, y});

test("extending the canvas gives a placement room beyond the viewport, until it is reset", () => {
    // The panel shows a 13×9 viewport.
    const layout = {columns: 13, rows: 9, groups: [], cards: []};
    assert.equal(view.visibleLayout(layout), layout);
    view.expandCanvas("rows", 20);
    assert.deepEqual(view.visibleLayout(layout), {...layout, rows: 20});
    view.expandCanvas("columns", 26);
    assert.deepEqual(view.visibleLayout(layout), {...layout, rows: 20, columns: 26});
    view.resetCanvasExpansion();
    assert.equal(view.visibleLayout(layout), layout);
});

test("the toolbar has no Add of its own: adding is the options menu's, and shut where the board takes nothing", () => {
    assert.equal(byId("add"), null);
    draw(empty);
    const add = byId("options-add");
    assert.deepEqual([add.lastElementChild.textContent, add.disabled, add.getAttribute("aria-label")], ["添加", false, "添加"]);
    // A locked board takes nothing, and with none read there is nothing to add to.
    view.render({...empty, locked: true}, true, new Set(), new Set(), null);
    assert.equal(add.disabled, true);
    view.render(null, true, new Set(), new Set(), null);
    assert.deepEqual([add.disabled, byId("options-button").disabled], [true, true]);
});

test("a board with nothing on it says how the first thing gets there, and only then", () => {
    const hint = () => byId("grid").querySelector(".qp-empty");
    draw(empty);
    assert.deepEqual([hint()?.textContent, hint()?.getAttribute("aria-hidden"), byId("grid").querySelector("[data-object]")],
        [tr("emptyBoard"), "true", null], "said on the board, and no control of it");
    // A locked board takes nothing, so it does not tell of ways in.
    view.render({...empty, locked: true}, true, new Set(), new Set(), null);
    assert.equal(hint(), null);
    // Something on it, in the grid or in the Dock, and the board needs no telling.
    draw({...empty, cards: [card(1, cell(0, 0))]});
    assert.equal(hint(), null);
    draw({...empty, cards: [card(1, {kind: "dock", index: 0})]});
    assert.equal(hint(), null);
    // An area with nothing in it yet is something on the board too.
    draw({...empty, groups: [{id: 1, workspace: 1, title: "办公", rect: {x: 0, y: 0, w: 3, h: 2}, display_mode: "expanded"}]});
    assert.equal(hint(), null);
});

test("with nothing to land on, the keyboard goes to what comes first on the board, or to the board itself", () => {
    draw(empty);
    view.focusObject();
    assert.equal(document.activeElement, byId("workspace"), "an empty board takes the keyboard itself");

    draw({...empty, cards: [card(1, cell(0, 0)), card(2, cell(1, 0))]});
    view.focusObject(99);
    assert.equal(document.activeElement.dataset.object, "1", "what comes first is where the arrow keys start");
    // What had the keyboard is gone, and nothing is left on the board: the board takes it.
    draw(empty);
    view.focusObject(1);
    assert.equal(document.activeElement, byId("workspace"));

    // An area's name comes first on the board but opens nothing: the first card is where Enter works.
    draw({...empty, groups: [{id: 5, workspace: 1, title: "办公", rect: {x: 0, y: 0, w: 4, h: 2}, display_mode: "expanded"}],
        cards: [card(3, {...cell(0, 0), group: 5}), card(1, cell(5, 0))]});
    byId("grid").querySelector('[data-object="5"]').focus();
    view.focusObject(null);
    assert.equal(document.activeElement.dataset.object, "3");
});

test("only the member that reaches the editable bottom right reserves space for resizing", () => {
    const group = {id: 5, workspace: 1, title: "开发", rect: {x: 1, y: 1, w: 3, h: 2}, display_mode: "expanded"};
    const layout = {...empty, groups: [group], cards: [
        card(1, {...cell(0, 1), group: 5}), card(2, {...cell(2, 0), group: 5}),
        {...card(3, {...cell(1, 1), group: 5}), span: {w: 2, h: 1}}, card(4, cell(4, 2)),
    ]};
    const reserved = () => [...view.grid.querySelectorAll("[data-resize-corner]")].map(node => node.dataset.object);
    draw(layout);
    assert.deepEqual(reserved(), ["3"]);
    draw(layout, true);
    assert.deepEqual(reserved(), []);
    draw({...layout, groups: [{...group, display_mode: "large", rect: {...group.rect, w: 2}}]});
    assert.deepEqual(reserved(), []);
});

test("the window's corners are a number of their own, apart from the frames inside it", () => {
    const sheet = readFileSync(new URL("../../css/views/quick-panel.css", import.meta.url), "utf8");
    // Set in plain pixels: the glass layer under the page is cut to the same number, which it
    // keeps in Rust, where a test compares the two.
    assert.match(sheet, /:root \{[^}]*--qp-window-radius: \d+px;/s);
    assert.match(sheet, /\.qp-window \{[^}]*border-radius: var\(--qp-window-radius\);/s);
    // What is inside the window — an area, a folder, a dialog, a notice — keeps to the theme's token.
    for (const block of [".qp-group::before {", ".qp-dialog {", ".qp-feedback {"]) {
        const body = sheet.slice(sheet.indexOf(block), sheet.indexOf("}", sheet.indexOf(block)));
        assert.match(body, /border-radius: var\(--qp-frame-radius\)/, block);
        assert.doesNotMatch(body, /--qp-window-radius/, block);
    }
    assert.equal(sheet.match(/var\(--qp-window-radius\)/g).length, 1, "the window alone is cut to it");
});

test("group guides fade independently while the full frame stays hidden at rest", () => {
    const sheet = readFileSync(new URL("../../css/views/quick-panel.css", import.meta.url), "utf8");
    const frame = sheet.split(".qp-group::before {")[1].split("}")[0];
    assert.match(frame, /opacity: var\(--qp-frame-opacity\)/);
    assert.match(sheet, /\.qp-group \{ --qp-frame-opacity: 0;/);
    assert.match(sheet, /\.qp-group-heading::after \{[^}]*linear-gradient\(to right, var\(--qp-line\), transparent\)/);
    assert.match(sheet, /\.qp-group::after \{[^}]*linear-gradient\(to bottom, var\(--qp-line\), transparent\)/);
    assert.match(sheet, /\.qp-group-body::after \{[^}]*at bottom right[^}]*pointer-events: none/);
    assert.match(sheet, /\.qp-group-resize \{[^}]*clip-path: polygon/);
});
