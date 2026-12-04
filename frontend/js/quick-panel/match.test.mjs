import assert from "node:assert/strict";
import test from "node:test";
import {dockPlace, gridPlace} from "./layout.js";
import {eachLimit, matchable, needsMatch, suggestedChoice} from "./match.js";

const file = path => ({kind: "file", path});

test("a card needs a match when nothing here opens it, unless a review could give it something", () => {
    const layout = {
        bindings: {1: file("C:\\one.txt")},
        sync: {targets: {3: {shared: {kind: "web"}, pending: true}, 4: {shared: {kind: "file"}, pending: false}}},
        cards: [],
    };
    const failed = new Set([5, 3]);
    assert.equal(needsMatch(layout, failed, {id: 1}), false, "bound and opening");
    assert.equal(needsMatch(layout, failed, {id: 2}), true, "never bound here");
    assert.equal(needsMatch(layout, failed, {id: 3}), true, "what it was bound to failed to open");
    assert.equal(needsMatch(layout, new Set(), {id: 3}), false, "waiting for a review that may bind it");
    assert.equal(needsMatch(layout, new Set(), {id: 4}), true, "a reviewed card with nothing bound");
});

test("every card without a binding is listed as laid out: each workspace, then the Dock", () => {
    const card = (id, place) => ({id, title: `Card ${id}`, span: {w: 1, h: 1}, place});
    const layout = {
        workspaces: [{id: 2, title: "B"}, {id: 1, title: "A"}],
        bindings: {5: file("C:\\five.txt")},
        sync: {targets: {7: {shared: {kind: "file"}, pending: true}}},
        cards: [
            card(1, gridPlace(null, 2, 0, 1)),
            card(2, gridPlace(null, 0, 1, 1)),
            card(3, gridPlace(null, 0, 0, 2)),
            card(4, dockPlace(1)),
            card(5, dockPlace(0)),
            card(6, gridPlace(9, 3, 0, 1)),
            card(7, gridPlace(null, 1, 0, 1)),
        ],
    };
    // Workspace 2 leads as it is listed first. In workspace 1 the row comes
    // first and the column orders it; a folder's member sits by its position.
    assert.deepEqual(matchable(layout, new Set()).map(card => card.id), [3, 1, 6, 2, 4]);
    // A card that failed to open joins them, in its place.
    assert.deepEqual(matchable(layout, new Set([5])).map(card => card.id), [3, 1, 6, 2, 5, 4]);
    assert.deepEqual(matchable(null, new Set()), []);
});

test("a review pre-selects a candidate only when it alone has the card's own name", () => {
    const candidate = (selection, confidence) => ({selection, confidence});
    assert.equal(suggestedChoice([candidate(1, "exact"), candidate(2, "likely")]), 0);
    assert.equal(suggestedChoice([candidate(1, "likely"), candidate(2, "exact")]), 1);
    assert.equal(suggestedChoice([candidate(1, "exact"), candidate(2, "exact")]), -1);
    assert.equal(suggestedChoice([candidate(1, "likely")]), -1);
    assert.equal(suggestedChoice([]), -1);
});

test("a bounded number of lookups run at once, and every one runs", async () => {
    let inFlight = 0;
    let peak = 0;
    const started = [];
    const done = [];
    const gate = {};
    const release = name => { gate[name]?.(); };
    await Promise.resolve();
    const all = eachLimit(["a", "b", "c", "d", "e"], 2, async name => {
        started.push(name);
        inFlight++;
        peak = Math.max(peak, inFlight);
        await new Promise(resolve => { gate[name] = resolve; });
        inFlight--;
        done.push(name);
    });
    assert.deepEqual(started, ["a", "b"]);
    release("b");
    await Promise.resolve(); await Promise.resolve();
    assert.deepEqual(started, ["a", "b", "c"]);
    release("a");
    release("c");
    await Promise.resolve(); await Promise.resolve();
    assert.deepEqual(started, ["a", "b", "c", "d", "e"]);
    for (const name of ["d", "e"]) release(name);
    await all;
    assert.equal(peak, 2);
    assert.deepEqual(done, ["b", "a", "c", "d", "e"]);
});
