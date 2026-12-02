import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {runInNewContext} from "node:vm";

const source = readFileSync(new URL("./main.js", import.meta.url), "utf8");
function section(start, end) {
    const startAt = source.indexOf(start);
    const endAt = source.indexOf(end, startAt);
    assert.ok(startAt >= 0 && endAt > startAt);
    return source.slice(startAt, endAt);
}

function setup() {
    const timers = new Map();
    const writes = [];
    const errors = [];
    const editor = {};
    let nextTimer = 0;
    const state = {readFails: false, writeFails: false, hideFails: false};
    const api = runInNewContext([
        section("let stickyUpdatedAt = null;", "/** 几何保存防抖计时器 */"),
        section("function scheduleSave()", "// ── 颜色面板"),
        section("let panelHideBusy", "function showContextMenu"),
        "stickyUpdatedAt = 7; ({scheduleSave, flushSave, stashInQuickPanel});",
    ].join("\n"), {
        stickyId: "note", isLoading: false, editorLeaseActive: false, tiptapEditor: null, textareaEl: editor,
        SAVE_DEBOUNCE_MS: 500,
        setTimeout(fn) { timers.set(++nextTimer, fn); return nextTimer; },
        clearTimeout(id) { timers.delete(id); },
        getContent: () => "Draft",
        async getStickyNote() {
            if (state.readFails) throw new Error("Temporary read failure");
            return {content: "Old", updatedAt: 7};
        },
        async updateStickyContent(id, content, revision) {
            writes.push({id, content, revision});
            if (state.writeFails) throw new Error("Temporary write failure");
            return 8;
        },
        async quickPanelDesktopNote() {
            if (state.hideFails) throw new Error("note_hide_failed");
            return {revision: 9};
        },
        syncWindowTitle() {},
        normalizeError: error => error,
        panelText: key => key,
        showError: error => errors.push(error),
        console: {error() {}, debug() {}},
    });
    return {api, state, editor, timers, writes, errors};
}

test("a failed stash read leaves a pending draft for ordinary hide to flush", async () => {
    const {api, state, editor, timers, writes, errors} = setup();
    api.scheduleSave();
    state.readFails = true;
    await api.stashInQuickPanel("note");
    assert.equal(editor.inert, false);
    assert.deepEqual(errors, ["noteSaveFailed"]);
    assert.equal(timers.size, 1);

    state.writeFails = true;
    assert.equal(await api.flushSave(), false);
    state.writeFails = false;
    assert.equal(await api.flushSave(), true);
    assert.deepEqual(writes, [
        {id: "note", content: "Draft", revision: 7},
        {id: "note", content: "Draft", revision: 7},
    ]);
    assert.equal(timers.size, 0);
});

test("a failed window hide after a successful stash write does not resave the draft", async () => {
    const {api, state, timers, writes, errors} = setup();
    api.scheduleSave();
    state.hideFails = true;
    await api.stashInQuickPanel("note");
    assert.deepEqual(errors, ["noteHideFailed"]);
    assert.equal(timers.size, 0);
    assert.equal(await api.flushSave(), true);
    assert.deepEqual(writes, [{id: "note", content: "Draft", revision: 7}]);
});
