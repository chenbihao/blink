import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {runInNewContext} from "node:vm";

// The title bar's × (0.31.11): what it does depends on what the note holds. A body
// is confirmed away first; a blank one goes straight to the host, which discards a
// blank draft and removes what is saved. The host may come back asking for another
// look (`needs_reconfirm`, with what the note now holds) — the second confirm
// carries that on. The host is a stand-in.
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

function gate() {
    let resolve;
    const promise = new Promise(yes => { resolve = yes; });
    return {promise, resolve};
}

function setup() {
    const timers = new Map();
    const removals = [];
    const hides = [];
    const errors = [];
    const editor = {};
    let nextTimer = 0;
    let focused = 0;
    const state = {body: "Draft", outcome: {kind: "removed"}, outcomes: null, removeError: null,
        removeGate: null, writeFails: false};
    const element = () => ({
        hidden: false, disabled: false, children: [], listeners: {}, textContent: "",
        append() {}, appendChild(node) { this.children.push(node); },
        addEventListener(type, listener) { (this.listeners[type] ??= []).push(listener); },
        focus() {},
    });
    const confirmOk = element();
    const confirmCancel = element();
    const context = {
        window: {},
        document: {documentElement: {lang: "zh-CN"}},
        stickyId: "note", stickyNote: {visible: true}, isLoading: false, editorLeaseActive: false, tiptapEditor: null,
        textareaEl: editor, contextMenuEl: null, geometryTimer: null, SAVE_DEBOUNCE_MS: 500,
        moreMenu: {hidden: true}, colorPalette: {hidden: true},
        setTimeout(fn) { timers.set(++nextTimer, fn); return nextTimer; },
        clearTimeout(id) { timers.delete(id); },
        // 0.31.11 移除确认的静态浮层。
        confirmEl: element(), confirmText: element(), confirmOk, confirmCancel,
        confirmResolve: null, removeInFlight: null,
        getContent: () => state.body,
        async removeStickyNote(id, revision, reconfirmed) {
            removals.push({id, revision, reconfirmed});
            if (state.removeGate) await state.removeGate.promise;
            if (state.removeError) throw state.removeError;
            // A queue lets a test answer the first exchange and change its mind about the next.
            return state.outcomes?.length ? state.outcomes.shift() : state.outcome;
        },
        async updateStickyContent(id, content, revision) {
            if (state.writeFails) throw new Error("Temporary write failure");
            return 8;
        },
        async closeStickyNote() {
            return state.outcome;
        },
        saveGeometry: async () => {},
        syncWindowTitle() {},
        hideWindow: () => hides.push("note"),
        exitEditorLease() {},
        hideContextMenu: () => { context.contextMenuEl = null; },
        focusEditor: () => { focused++; },
        normalizeError, errorMessage,
        panelText: (key, args) => (args && "summary" in args ? `${key}:${args.summary}` : key),
        showError: error => errors.push(error),
        console: {error() {}, debug() {}, log() {}, warn() {}},
    };
    const api = runInNewContext([
        section("let stickyUpdatedAt = null;", "/** 几何保存防抖计时器 */"),
        section("function scheduleSave()", "// ── 颜色面板"),
        section("function deriveTitle(content, locale) {", "// ── Tiptap IR 编辑器初始化"),
        // 关闭与移除共用一段；段尾是 showError 的注释行，showError 用沙箱的替身。
        section("/** 正在进行的关闭", " * 显示错误反馈（便签窗口内）。"),
        // 错误码到文案的映射，到 showError 的注释行为止。
        section("function hostErrorCode(error) {", " * 显示错误反馈（便签窗口内）。"),
        section("let panelHideBusy", "function showContextMenu"),
        "stickyUpdatedAt = 7; bindConfirm(); ({scheduleSave, flushSave, closeSticky, removeSticky, hidePopups, confirmEl, confirmText, confirmOk, confirmCancel});",
    ].join("\n"), context);
    return {api, context, state, editor, timers, removals, hides, errors, confirmText: context.confirmText,
        confirmOk, confirmCancel, focused: () => focused};
}

/** Answer the confirm on show, the way its buttons do. */
async function answer({confirmOk, confirmCancel}, yes) {
    await Promise.all(((yes ? confirmOk : confirmCancel).listeners.click ?? []).map(run => run()));
}

test("× on a blank note asks the host once: a blank draft is discarded, and the window stands for no note", async () => {
    const {api, context, state, removals, hides} = setup();
    state.body = "";
    state.outcome = {kind: "discarded"};
    await api.removeSticky();
    assert.deepEqual(removals, [{id: "note", revision: 7, reconfirmed: true}],
        "nothing to confirm: no body to lose, and the host may discard the draft itself");
    assert.deepEqual([context.stickyId, hides], [null, ["note"]], "the window is put away");
});

test("the debounced body rides along: the removal runs on the revision the flush brought back", async () => {
    const {api, context, state, removals, timers} = setup();
    api.scheduleSave();
    assert.equal(timers.size, 1, "an edit is waiting for its debounce");
    const removing = api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: context.confirmOk, confirmCancel: context.confirmCancel}, true);
    await removing;
    assert.deepEqual(removals, [{id: "note", revision: 8, reconfirmed: false}],
        "the revision is the one the flush wrote, not the one held before it");
    assert.equal(timers.size, 0, "nothing is left to flush");
});

test("× on a note with a body confirms first; cancelling leaves everything as it was", async () => {
    const {api, context, state, removals, errors, confirmText, focused} = setup();
    const removing = api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(context.confirmEl.hidden, false, "the confirm is on show");
    assert.equal(confirmText.textContent, "removeNoteConfirm:Draft",
        "the summary is what the note's first line says");
    assert.deepEqual(removals, [], "nothing is asked of the host before the confirm");

    await answer({confirmOk: context.confirmOk, confirmCancel: context.confirmCancel}, false);
    await removing;
    assert.equal(context.confirmEl.hidden, true);
    assert.deepEqual([removals, errors, context.stickyId], [[], [], "note"], "cancelled: the note stays");

    // A second × goes through: the debounced body and geometry go with it.
    const again = api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: context.confirmOk, confirmCancel: context.confirmCancel}, true);
    await again;
    assert.deepEqual(removals, [{id: "note", revision: 7, reconfirmed: false}]);
    assert.equal(context.stickyId, null);
});

test("what the host says is not current is confirmed again with what it returned", async () => {
    const {api, context, state, removals, confirmText} = setup();
    state.outcomes = [{kind: "needs_reconfirm", revision: 12, summary: "新的一行"}];
    state.outcome = {kind: "removed"};
    const removing = api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: context.confirmOk, confirmCancel: context.confirmCancel}, true);
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.deepEqual(removals, [{id: "note", revision: 7, reconfirmed: false}], "the first exchange ran");
    assert.equal(context.confirmEl.hidden, false, "and the host's answer asks for another look");
    assert.equal(confirmText.textContent, "removeNoteReconfirm:新的一行",
        "the second confirm says what the note now holds");

    await answer({confirmOk: context.confirmOk, confirmCancel: context.confirmCancel}, false);
    await removing;
    assert.deepEqual(removals.map(remove => remove.reconfirmed), [false], "cancelling stops there");

    const next = setup();
    next.state.outcomes = [
        {kind: "needs_reconfirm", revision: 12, summary: "新的一行"},
        {kind: "removed"},
    ];
    const retrying = next.api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: next.context.confirmOk, confirmCancel: next.context.confirmCancel}, true);
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: next.context.confirmOk, confirmCancel: next.context.confirmCancel}, true);
    await retrying;
    assert.deepEqual(next.removals, [
        {id: "note", revision: 7, reconfirmed: false},
        {id: "note", revision: 12, reconfirmed: true},
    ], "the second confirm carries the revision the host returned");
    assert.equal(next.context.stickyId, null, "removed at last: the window stands for no note");
});

test("a removal the host refuses keeps the note and says why; a save that failed does not stop the removal", async () => {
    const {api, context, state, removals, errors} = setup();
    state.removeError = {code: "conflict", message: "便签已被修改，请重试", retryable: true};
    const removing = api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: context.confirmOk, confirmCancel: context.confirmCancel}, true);
    await removing;
    assert.deepEqual(errors, ["noteChangedConflict"], "the confirm was for another body: try again");
    assert.equal(context.stickyId, "note");

    const failed = setup();
    failed.state.removeError = {code: "note_hide_failed", message: "hide failed", detail: {updatedAt: 12}};
    failed.state.body = "";
    await failed.api.removeSticky();
    assert.deepEqual(failed.errors, ["noteHideFailed"]);
    assert.equal(failed.context.stickyId, "note", "the window still stands for its note");

    // The debounced save failing does not hold the removal back: the host checks
    // the revision, and a moved one comes back as a conflict to confirm again.
    const unsaved = setup();
    unsaved.state.writeFails = true;
    const unsaving = unsaved.api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    await answer({confirmOk: unsaved.context.confirmOk, confirmCancel: unsaved.context.confirmCancel}, true);
    await unsaving;
    assert.deepEqual(unsaved.removals, [{id: "note", revision: 7, reconfirmed: false}]);
    assert.equal(unsaved.context.stickyId, null);
});

test("Escape answers the confirm before it means anything else", async () => {
    const {api, context, removals} = setup();
    const removing = api.removeSticky();
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(api.hidePopups(), true, "the confirm is a popup");
    assert.equal(context.confirmEl.hidden, true, "and it is gone");
    await removing;
    assert.deepEqual(removals, [], "Esc cancelled it, as the confirm's own cancel does");
    assert.equal(api.hidePopups(), false, "with nothing open, Esc is free for the close");
});
