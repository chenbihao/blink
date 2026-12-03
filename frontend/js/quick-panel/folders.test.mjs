import assert from "node:assert/strict";
import {test} from "node:test";
import {gridPlace} from "./layout.js";
import {installPanel} from "./panel-test-support.mjs";

// The flyout is the real popover over the real view, so it needs their DOM.
const panel = installPanel();
const view = await import("./view.js");
const {closePopover, isPopoverOpen} = await import("./popover.js");
const {createFolders} = await import("./folders.js");

const folder = {id: 7, title: "Tools", display_mode: "compact", rect: {x: 0, y: 0, w: 1, h: 1}};
const layout = {
    columns: 12, rows: 6, groups: [folder], bindings: {}, sync: {},
    cards: [1, 2, 3].map(id => ({id, title: `Card ${id}`, span: {w: 1, h: 1}, place: gridPlace(7, id - 1, 0)})),
};
// The folder on the grid: its frame, and the name the keyboard reaches.
const frame = document.createElement("section");
frame.className = "qp-folder";
frame.dataset.folder = "7";
const name = document.createElement("button");
name.dataset.object = "7";
frame.append(name);
view.grid.append(frame);

const folders = createFolders({
    state: () => ({layout}), usage: () => null, failed: () => new Set(), opening: () => new Set(),
});
const tiles = () => document.getElementById("popover-body").querySelectorAll("[data-index]");

test("a folder's flyout is rebuilt, not closed, by a render while it is open", () => {
    folders.show(7);
    assert.equal(folders.isOpen(), true);
    assert.equal(frame.hasAttribute("data-open"), true);
    assert.equal(tiles().length, 3);

    // What main.js does after every commit while the flyout is open.
    folders.rendered();
    assert.equal(folders.isOpen(), true);
    assert.equal(frame.hasAttribute("data-open"), true);
    assert.ok(view.popover.contains(document.activeElement), "the keyboard is still in the flyout");

    // It is still followed: the next render builds it over the new grid as well.
    folders.rendered();
    assert.equal(tiles().length, 3);
    assert.equal(folders.isOpen(), true);

    // And it closes the way a flyout does.
    closePopover();
    assert.equal(folders.isOpen(), false);
    assert.equal(frame.hasAttribute("data-open"), false);
    assert.equal(isPopoverOpen(), false);
});

test("a press on the folder's own tile closes the flyout, and the click that ends it does not open it again", () => {
    folders.show(7);
    assert.equal(isPopoverOpen(), true);
    document.fire("pointerdown", {target: name});
    // The browser dismisses it on a press outside, as it does for any popover.
    view.popover.hidePopover();
    assert.equal(folders.isOpen(), false);
    folders.toggle(7);
    assert.equal(isPopoverOpen(), false);

    // A later press on the tile opens it.
    document.fire("pointerdown", {target: name});
    folders.toggle(7);
    assert.equal(folders.isOpen(), true);
    closePopover();
});
