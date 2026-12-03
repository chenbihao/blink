import assert from "node:assert/strict";
import {test} from "node:test";
import {canvasSize, dissolvePlan, dockPlace, dropOutcome, gridPlace} from "./layout.js";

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

test("dissolving only asks for positions when a member has nowhere to go", () => {
    const grouped = {
        ...layout,
        groups: [{id: 1, title: "Work", rect: {x: 0, y: 0, w: 3, h: 3}}],
        cards: [
            {id: 1, title: "A", span: {w: 1, h: 1}, place: gridPlace(1, 0, 0)},
            {id: 2, title: "B", span: {w: 1, h: 1}, place: gridPlace(1, 1, 0)},
            {id: 3, title: "C", span: {w: 1, h: 1}, place: gridPlace(null, 5, 5)},
        ],
    };
    const free = dissolvePlan(grouped, grouped.groups[0]);
    assert.equal(free.valid, true);
    assert.deepEqual(free.outside.map(card => card.id), [3]);
    // Members keep the cells they occupied inside the group.
    assert.deepEqual(free.placements, {1: gridPlace(null, 0, 1), 2: gridPlace(null, 1, 1)});

    // In a consistent layout every member's cell is free once the frame is
    // gone. The fallback only matters for a layout that is already overlapped.
    const jammed = {
        columns: 2, rows: 2,
        groups: [{id: 1, title: "Work", rect: {x: 0, y: 0, w: 2, h: 2}}],
        cards: [
            {id: 1, title: "A", span: {w: 2, h: 1}, place: gridPlace(1, 0, 0)},
            {id: 2, title: "B", span: {w: 1, h: 1}, place: gridPlace(1, 0, 0)},
            {id: 3, title: "C", span: {w: 1, h: 1}, place: gridPlace(null, 0, 0)},
            {id: 4, title: "D", span: {w: 1, h: 1}, place: gridPlace(null, 1, 0)},
        ],
    };
    const stuck = dissolvePlan(jammed, jammed.groups[0]);
    assert.equal(stuck.valid, false);
    // The larger member claims the only row; the other falls back to its own cell.
    assert.deepEqual(stuck.placements, {1: gridPlace(null, 0, 1), 2: gridPlace(null, 0, 1)});
});

test("only a drop that needs a decision comes back as anything but direct", () => {
    const row = (status, place = null) => ({status, place});
    assert.deepEqual(dropOutcome({rows: [row("ready", gridPlace(null, 0, 0))]}), {kind: "direct"});
    assert.deepEqual(dropOutcome({rows: [row("ready", {}), row("ready", {})]}), {kind: "direct"});
    for (const plan of [
        {rows: [row("ready", {}), row("duplicate", {})]},
        {rows: [row("ready", {})], omitted: 3},
        {rows: [row("ready", {})], suggestPaste: true},
        {rows: [row("duplicate", {}), row("invalid_target")]},
        {rows: [row("duplicate", {}), row("duplicate", null)]},
    ]) {
        assert.deepEqual(dropOutcome(plan).kind, "choose", JSON.stringify(plan));
    }
    assert.deepEqual(dropOutcome({rows: [row("duplicate", {})]}), {kind: "existing"});
    assert.deepEqual(dropOutcome({rows: [row("duplicate", {}), row("duplicate", {})]}), {kind: "existing"});
    assert.deepEqual(dropOutcome({rows: [row("invalid_target")]}), {kind: "rejected", status: "invalid_target"});
    assert.deepEqual(dropOutcome({rows: [row("no_space")]}), {kind: "rejected", status: "no_space"});
    assert.deepEqual(dropOutcome({rows: [row("duplicate")]}), {kind: "rejected", status: "duplicate"});
    assert.deepEqual(dropOutcome({rows: []}), {kind: "rejected", status: "invalid_target"});
});
