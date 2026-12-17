import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {runInNewContext} from "node:vm";

// When the note loads (or a warm window is handed a new note), the host has just placed the window
// on the geometry stored for it. A late DPI change may still rewrite the size, and a monitor that is
// not connected makes the host clamp the note onto the nearest screen. None of that is the user's
// doing, so moves and resizes in that moment must not be written back and make a one-off offset
// permanent. Saves the note asks for itself (collapse, stash, close, the flush before exit) still go
// through. Run from the real source.
const source = readFileSync(new URL("./main.js", import.meta.url), "utf8").replace(/\r\n/g, "\n");
const startAt = source.indexOf("// ── 窗口几何追踪与持久化");
const endAt = source.indexOf("// ── 右键菜单（0.17.7）", startAt);
assert.ok(startAt >= 0 && endAt > startAt);

globalThis.window = globalThis;
const {normalizeError} = await import("../shared/tauri.js");

function setup() {
    const timers = new Map();
    const writes = [];
    const listeners = {};
    let nextTimer = 0;
    let now = 1000;
    const window = {
        onMoved(fn) { listeners.moved = fn; },
        onResized(fn) { listeners.resized = fn; },
        outerPosition: async () => ({x: 1400, y: 300}),
        outerSize: async () => ({width: 440, height: 410}),
    };
    const context = {
        window: {}, stickyId: "note", geometryTimer: null, GEOMETRY_DEBOUNCE_MS: 300,
        performance: {now: () => now},
        setTimeout(fn) { timers.set(++nextTimer, fn); return nextTimer; },
        clearTimeout(id) { timers.delete(id); },
        getCurrentWindow: () => window,
        stickyGeneration: 1,
        enqueueMutation: task => task(1),
        applyRevision() {},
        async updateStickyGeometry(id, x, y, width, height) {
            writes.push({id, x, y, width, height});
            return 9;
        },
        normalizeError,
        console: {error() {}},
    };
    const api = runInNewContext(
        source.slice(startAt, endAt) + "\n({markGeometryRestored, bindGeometryTracking, scheduleGeometrySave, saveGeometry});",
        context,
    );
    return {api, timers, writes, listeners, tick: ms => { now += ms; }};
}

/** Run whatever the debounce left pending and let their writes land. */
async function fire(timers) {
    for (const run of [...timers.values()]) run();
    await new Promise(resolve => setImmediate(resolve));
}

test("moves and resizes right after a load stay out of the store; the user's own later ones are saved", async () => {
    const {api, timers, writes, listeners, tick} = setup();
    api.bindGeometryTracking();
    api.markGeometryRestored();
    tick(100);
    listeners.moved();
    listeners.resized();
    assert.equal(timers.size, 0, "nothing is even scheduled while the window settles");

    tick(400);
    listeners.moved();
    assert.equal(timers.size, 1);
    tick(300);
    await fire(timers);
    assert.deepEqual(writes, [{id: "note", x: 1400, y: 300, width: 440, height: 410}]);
});

test("a save the host's placement had already scheduled is dropped when the note loads", async () => {
    const {api, timers, writes, listeners} = setup();
    api.bindGeometryTracking();
    listeners.resized();
    assert.equal(timers.size, 1);

    api.markGeometryRestored();
    assert.equal(timers.size, 0);
    await fire(timers);
    assert.equal(writes.length, 0);
});

test("saves the note asks for itself are not held back", async () => {
    const {api, writes} = setup();
    api.markGeometryRestored();
    await api.saveGeometry();
    assert.equal(writes.length, 1);
});

test("without a load the debounce is as before", async () => {
    const {api, timers, writes, listeners, tick} = setup();
    api.bindGeometryTracking();
    listeners.moved();
    listeners.moved();
    assert.equal(timers.size, 1);
    tick(300);
    await fire(timers);
    assert.equal(writes.length, 1);
});
