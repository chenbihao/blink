import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

installPanel();
const view = await import("./view.js");

test("extending the canvas gives a placement room beyond the viewport, until it is reset", () => {
    // The panel shows a 13×9 viewport.
    const layout = {columns: 13, rows: 9, groups: [], cards: []};
    assert.equal(view.visibleLayout(layout), layout);
    view.expandCanvas("rows", 20);
    assert.deepEqual(view.visibleLayout(layout), {...layout, rows: 20});
    view.expandCanvas("columns", 26);
    assert.deepEqual(view.visibleLayout(layout), {...layout, columns: 26, rows: 20});
    view.resetCanvasExpansion();
    assert.equal(view.visibleLayout(layout), layout);
});
