import assert from "node:assert/strict";
import {test} from "node:test";
import {canvasSize, dockPlace, gridPlace} from "./layout.js";

const layout = {columns: 24, rows: 16, groups: [], cards: []};
const narrow = {w: 9, h: 4};

test("an empty canvas shrinks with the viewport even after saved expansions", () => {
    const withDock = {...layout, cards: [{place: dockPlace(0), span: {w: 2, h: 2}}]};
    assert.deepEqual(canvasSize(withDock, narrow, {}), {columns: 9, rows: 4});
    assert.deepEqual(canvasSize(withDock, {w: 14, h: 8}, {}), {columns: 14, rows: 8});
});

test("offscreen cards and groups remain reachable at their occupied extents", () => {
    const occupied = {
        ...layout,
        groups: [{id: 1, rect: {x: 4, y: 6, w: 2, h: 3}}],
        cards: [{place: gridPlace(null, 11, 1), span: {w: 2, h: 1}}],
    };
    assert.deepEqual(canvasSize(occupied, narrow, {}), {columns: 13, rows: 9});
    assert.deepEqual(canvasSize(layout, narrow, {}), {columns: 9, rows: 4});
});

test("manual expansion affects only the placement preview", () => {
    assert.deepEqual(canvasSize(layout, narrow, {rows: 10}), {columns: 9, rows: 10});
    assert.deepEqual(canvasSize(layout, narrow, {}), {columns: 9, rows: 4});
});
