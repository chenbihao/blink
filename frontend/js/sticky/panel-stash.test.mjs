import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {runInNewContext} from "node:vm";

// The desktop note's two ways off the desktop, run from the real source: stashing it
// into the Quick Panel and closing it (×, Esc and a window-close request are the same
// call). Both save the last edits first and let the host commit; the host is a stand-in.
// The source is read with the line endings git leaves on this machine; one kind is enough here.
const source = readFileSync(new URL("./main.js", import.meta.url), "utf8").replace(/\r\n/g, "\n");
function section(start, end) {
    const startAt = source.indexOf(start);
    const endAt = source.indexOf(end, startAt);
    assert.ok(startAt >= 0 && endAt > startAt);
    return source.slice(startAt, endAt);
}

globalThis.window = globalThis;
const {errorMessage, normalizeError} = await import("../shared/tauri.js");

/** A promise the test settles by hand, for a call the host has not answered yet. */
function gate() {
    let resolve;
    const promise = new Promise(yes => { resolve = yes; });
    return {promise, resolve};
}

function setup() {
    const timers = new Map();
    const writes = [];
    const closes = [];
    const hides = [];
    const geometry = [];
    const errors = [];
    const editor = {};
    let nextTimer = 0;
    let focused = 0;
    const state = {readFails: false, writeFails: false, hostError: null, closeError: null, writeGate: null,
        closeGate: null, readGate: null, outcome: {kind: "collapsed", updatedAt: 8}};
    const answers = [];
    const context = {
        window: {},
        stickyId: "note", stickyNote: {visible: true}, isLoading: false, editorLeaseActive: false, tiptapEditor: null,
        textareaEl: editor, contextMenuEl: null, geometryTimer: null, SAVE_DEBOUNCE_MS: 500,
        setTimeout(fn) { timers.set(++nextTimer, fn); return nextTimer; },
        clearTimeout(id) { timers.delete(id); },
        // 0.31.11 移除确认的静态浮层：retireWindow 会经 hideConfirm 摸到它们。
        confirmEl: {open: false}, confirmText: {}, confirmOk: {}, confirmCancel: {},
        confirmResolve: null, removeInFlight: null,
        getContent: () => "Draft",
        async getStickyNote() {
            if (state.readGate) await state.readGate.promise;
            if (state.readFails) throw new Error("Temporary read failure");
            return state.savedNote ?? {content: "Old", updatedAt: 7};
        },
        async updateStickyContent(id, content, revision) {
            writes.push({id, content, revision});
            if (state.writeGate) await state.writeGate.promise;
            if (state.writeFails) throw new Error("Temporary write failure");
            return 8;
        },
        async quickPanelDesktopNote(id, action) {
            answers.push({id, ...action});
            // The host's commands answer a refusal with a bare string, as `Result<_, String>` reaches the window.
            if (state.hostError) throw state.hostError;
            return {revision: 9};
        },
        async closeStickyNote(id, content, revision) {
            closes.push({id, content, revision});
            if (state.closeGate) await state.closeGate.promise;
            if (state.closeError) throw state.closeError;
            return state.outcome;
        },
        saveGeometry: async () => geometry.push("save"),
        syncStashEntries() {},
        syncWindowTitle() {},
        hideWindow: () => hides.push("note"),
        exitEditorLease() {},
        hideContextMenu: () => { context.contextMenuEl = null; },
        focusEditor: () => { focused++; },
        normalizeError, errorMessage,
        panelText: key => key,
        showError: error => errors.push(error),
        console: {error() {}, debug() {}, log() {}, warn() {}},
    };
    const api = runInNewContext([
        section("let stickyUpdatedAt = null;", "/** 几何保存防抖计时器 */"),
        section("function scheduleSave()", "// ── 颜色面板"),
        section("/** 正在进行的关闭", "/**\n * 显示错误反馈（便签窗口内）。"),
        section("let panelHideBusy", "function showContextMenu"),
        section("window.__stickyRequestClose =", "/**\n * 应用退出时"),
        "stickyUpdatedAt = 7; ({scheduleSave, flushSave, stashInQuickPanel, closeSticky, hidePopups});",
    ].join("\n"), context);
    return {api, context, state, editor, timers, writes, closes, hides, errors, answers, geometry, focused: () => focused};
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
    state.hostError = "note_hide_failed";
    await api.stashInQuickPanel("note");
    assert.deepEqual(errors, ["noteHideFailed"]);
    assert.equal(timers.size, 0);
    assert.equal(await api.flushSave(), true);
    assert.deepEqual(writes, [{id: "note", content: "Draft", revision: 7}]);
});

test("what the host refuses is said in so many words; a request that is no longer this window's says nothing", async () => {
    // Stashing is off because Chord or the panel entry is: the menu item was there when it was opened.
    const stashed = setup();
    stashed.state.hostError = "note_stash_unavailable";
    await stashed.api.stashInQuickPanel("note");
    assert.deepEqual(stashed.errors, ["noteStashUnavailable"]);
    assert.equal(stashed.timers.size, 0, "nothing was saved, so nothing is left to flush");

    // Another entry wrote the note between the save and the commit.
    const changed = setup();
    changed.state.hostError = "conflict";
    await changed.api.stashInQuickPanel("note");
    assert.deepEqual(changed.errors, ["noteChangedConflict"]);

    // The spare window was handed to another note while the request was out: there is nobody to tell.
    for (const stale of ["old_session", "wrong_window"]) {
        const gone = setup();
        gone.state.hostError = stale;
        await gone.api.stashInQuickPanel("note");
        assert.deepEqual(gone.errors, [], stale);
    }
});

test("closing saves the last edits with the current revision and leaves window visibility to the host", async () => {
    // A save the host has not answered yet is ahead of the close in the queue.
    const {api, state, timers, writes, closes, hides} = setup();
    state.writeGate = gate();
    api.scheduleSave();
    const saving = api.flushSave();
    await new Promise(resolve => setTimeout(resolve, 0));
    const closing = api.closeSticky();
    state.writeGate.resolve();
    await Promise.all([saving, closing]);
    assert.deepEqual(writes, [{id: "note", content: "Draft", revision: 7}]);
    assert.deepEqual(closes, [{id: "note", content: "Draft", revision: 8}], "the revision is the one the earlier save brought back");
    assert.equal(await closing, "success");
    assert.deepEqual([hides, timers.size], [[], 0], "a late reply must not hide a reopened window");

    // The debounced edits of the next round go with the close itself.
    const next = setup();
    next.api.scheduleSave();
    assert.equal(await next.api.closeSticky(), "success");
    assert.deepEqual(next.closes, [{id: "note", content: "Draft", revision: 7}]);
    assert.equal(next.timers.size, 0);
});

test("a blank draft the host discards retires the window: it hides, and nothing more is asked of the host in its name", async () => {
    const {api, context, state, closes, hides} = setup();
    state.outcome = {kind: "discarded"};
    assert.equal(await api.closeSticky(), "success");
    assert.deepEqual([hides, context.stickyId], [["note"], null], "the window is put away and stands for no note");
    // Edits that arrive late belong to nobody: they are not saved, and closing again only hides.
    api.scheduleSave();
    await api.flushSave();
    assert.equal(await api.closeSticky(), "success");
    assert.deepEqual([closes.length, hides], [1, ["note", "note"]], "the host was asked once, for the close that discarded the draft");
});

test("a close the host refuses keeps the window and its content, says why, and answers a window-close request with the reason", async () => {
    const conflict = setup();
    conflict.state.closeError = {code: "conflict", message: "便签已被修改，请重试", retryable: true};
    assert.equal(await conflict.api.closeSticky(), "conflict", "the window stays open, so the host must not collapse it instead");
    assert.deepEqual([conflict.hides, conflict.errors, conflict.editor.inert, conflict.focused()],
        [[], ["noteChangedConflict"], false, 1], "nothing is hidden, the reason is said, and the editor can be typed in again");

    const failed = setup();
    failed.state.closeError = {code: "window_error", message: "便签未能收起，内容已保存，请重试", retryable: true};
    assert.equal(await failed.api.closeSticky(), "error");
    assert.deepEqual(failed.errors, ["便签未能收起，内容已保存，请重试"], "what the host said about it is kept, and nothing else is added");
    assert.deepEqual(failed.hides, []);
});

test("after the host saves the body but cannot hide, retry uses the saved revision", async () => {
    const {api, state, closes, errors} = setup();
    api.scheduleSave();
    state.closeError = {code: "note_hide_failed", message: "hide failed", detail: {updatedAt: 12}};
    assert.equal(await api.closeSticky(), "error");
    assert.deepEqual(errors, ["noteHideFailed"]);
    state.closeError = null;
    assert.equal(await api.closeSticky(), "success");
    assert.deepEqual(closes.map(close => close.revision), [7, 12]);
});

test("×, Esc and a window-close request that arrive together are one close", async () => {
    const {api, context, state, closes, hides} = setup();
    state.closeGate = gate();
    const first = api.closeSticky();
    const second = api.closeSticky();
    assert.equal(context.window.__stickyRequestClose("previous"), undefined);
    assert.equal(context.window.__stickyRequestClose("note"), first);
    assert.equal(second, first, "the same close, not another one queued behind it");
    state.closeGate.resolve();
    assert.equal(await first, "success");
    assert.equal(await api.closeSticky(), "success", "a close asked for after the first is done is a new one");
    assert.deepEqual([closes.length, hides], [2, []]);
});

test("a hide the panel asked for is declined without a word when this window no longer shows the note, or another hide is on its way", async () => {
    // The spare window was handed to another note before the request arrived.
    const gone = setup();
    await gone.api.stashInQuickPanel("another", 5);
    assert.deepEqual(gone.answers, [{id: "another", kind: "hide_reply", request: 5, revision: null}],
        "the host is told there is no revision to commit");
    assert.deepEqual([gone.writes, gone.errors], [[], []]);

    // Asked for twice at once: the second waits for nothing and saves nothing.
    const twice = setup();
    twice.api.scheduleSave();
    twice.state.readGate = gate();
    const first = twice.api.stashInQuickPanel("note", 1);
    await new Promise(resolve => setTimeout(resolve, 0));
    await twice.api.stashInQuickPanel("note", 2);
    assert.deepEqual(twice.answers, [{id: "note", kind: "hide_reply", request: 2, revision: null}]);
    twice.state.readGate.resolve();
    await first;
    assert.deepEqual(twice.answers.map(answer => [answer.kind, answer.request ?? null, answer.revision]),
        [["hide_reply", 2, null], ["hide_reply", 1, 8]], "the first went through with the revision it saved under");
    assert.deepEqual(twice.writes, [{id: "note", content: "Draft", revision: 7}]);
});

test("a removal handoff flushes pending text without advancing the revision on every confirmation", async () => {
    const {api, state, writes, answers, geometry} = setup();
    api.scheduleSave();
    await api.stashInQuickPanel("note", 1, true);
    state.savedNote = {content: "Draft", updatedAt: 8};
    await api.stashInQuickPanel("note", 2, true);
    assert.deepEqual(writes, [{id: "note", content: "Draft", revision: 7}]);
    assert.deepEqual(geometry, [], "save-only must not change the geometry or its revision");
    assert.deepEqual(answers.map(answer => answer.revision), [8, 8]);
});

test("Escape closes an open menu first: only when none is open is it a close", () => {
    const {api, context} = setup();
    const menu = {hidden: true};
    context.moreMenu = menu;
    context.colorPalette = {hidden: true};
    assert.equal(api.hidePopups(), false, "nothing was open");
    menu.hidden = false;
    context.contextMenuEl = {};
    assert.equal(api.hidePopups(), true);
    assert.deepEqual([menu.hidden, context.contextMenuEl], [true, null]);
    assert.equal(api.hidePopups(), false);
});
