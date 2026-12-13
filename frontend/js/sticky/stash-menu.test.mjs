import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {runInNewContext} from "node:vm";

// The two places a desktop note offers "Put away in Workbench" — its More menu and
// its context menu — are one shared set of entries in one order (0.31.11: put away,
// the editor, then locating it in the Notes column), read one answer and run one
// entry. Whether putting away is on is the host's to say (Chord's switch and the
// panel's entry), so every opening asks again, and a choice is never asked twice.
// The host is a stand-in.
const source = readFileSync(new URL("./main.js", import.meta.url), "utf8").replace(/\r\n/g, "\n");
function section(start, end) {
    const startAt = source.indexOf(start);
    const endAt = source.indexOf(end, startAt);
    assert.ok(startAt >= 0 && endAt > startAt);
    return source.slice(startAt, endAt);
}

const settle = () => new Promise(resolve => setTimeout(resolve, 0));

function setup() {
    const host = {stashable: false, statusError: null, statusGate: null};
    const asks = [];
    const stashed = [];
    const element = () => ({
        hidden: false, disabled: false, children: [], listeners: {}, style: {}, textContent: "", isConnected: true,
        append(...nodes) { this.children.push(...nodes); },
        appendChild(node) { this.children.push(node); },
        addEventListener(type, listener) { (this.listeners[type] ??= []).push(listener); },
        getBoundingClientRect() { return {width: 140, height: 20 * this.children.filter(child => !child.hidden).length}; },
    });
    const rootEl = element();
    rootEl.getBoundingClientRect = () => ({width: 200, height: 150});
    const moreCollapse = element();
    const moreBtn = element();
    const moreMenu = element();
    const context = {
        stickyId: "note", stickyGeneration: 1, stickyNote: {color: "yellow"}, panelHideBusy: false, contextMenuEl: null,
        moreCollapse, moreBtn, moreMenu, colorPalette: element(), rootEl,
        moreOpenEditor: element(), moreLocate: element(),
        // 0.31.11 移除确认的静态浮层：共用菜单的文案刷新与收起指令会摸到它们。
        confirmEl: {hidden: true}, confirmText: element(), confirmOk: element(), confirmCancel: element(),
        confirmResolve: null, removeInFlight: null, syncWindowTitle() {}, hideConfirm() {}, getContent: () => "",
        document: {createElement: element},
        async quickPanelDesktopNote(id, action) {
            asks.push(action);
            if (host.statusGate) return await host.statusGate.promise;
            if (host.statusError) throw host.statusError;
            return {stashable: host.stashable};
        },
        stashInQuickPanel: (...args) => stashed.push(args),
        openInEditor() {}, locateInNotes() {}, makeSeparator: element,
        hideContextMenu() { context.contextMenuEl = null; },
        t: key => key, panelText: key => key,
    };
    const api = runInNewContext([
        section("function bindMoreMenu() {", "/** 在独立编辑器中打开这条便签"),
        section("let stashAllowed = false;", "// ── 窗口控制 ──"),
        section("/** 右键菜单打开时的位置", "function hideContextMenu() {"),
        "bindMoreMenu(); ({refreshLocalizedUi, refreshStashAvailability, syncStashEntries, stashFromMenu, showContextMenu});",
    ].join("\n"), context);
    return {api, context, host, asks, stashed, moreCollapse,
        moreOpenEditor: context.moreOpenEditor, moreLocate: context.moreLocate, moreBtn, moreMenu};
}

/** The collapse entry of the context menu on show: the shared menu leads with it (0.31.11). */
const stashOf = context => context.contextMenuEl.children[0];
/** Choose what a button does, as a click on it does. */
const choose = control => Promise.all((control.listeners.click ?? []).map(run => run({stopPropagation() {}})));

test("both menus are one shared set in one order, and the color row has moved to the title bar", () => {
    const {api, context} = setup();
    // The More menu says what it offers, in the shared order and words.
    api.refreshLocalizedUi();
    assert.deepEqual(
        [context.moreCollapse, context.moreOpenEditor, context.moreLocate].map(item => item.textContent),
        ["collapseNote", "openNoteEditor", "locateNote"]);
    // The context menu is the same set in the same order, with a separator before
    // the locating entry; nothing about colors is on it.
    api.showContextMenu(10, 10);
    const menu = context.contextMenuEl;
    assert.deepEqual(
        menu.children.map(item => item.textContent),
        ["collapseNote", "openNoteEditor", "", "locateNote"]);
    assert.equal(menu.children[2].children.length, 0, "the separator is its own row");
});

test("the entry is in both menus only while the host says stashing is on, and every opening asks again", async () => {
    const {api, context, host, moreCollapse, moreBtn, moreMenu, asks} = setup();
    api.syncStashEntries();
    assert.equal(moreCollapse.hidden, true, "nothing has been asked yet: the entry waits for an answer");

    // Chord's switch and the panel's entry: only both on is on. The window hears the host's yes or no.
    for (const [chordOn, entryOn] of [[true, true], [true, false], [false, true], [false, false]]) {
        host.stashable = chordOn && entryOn;
        await api.refreshStashAvailability().then(api.syncStashEntries);
        assert.equal(moreCollapse.hidden, !(chordOn && entryOn), `Chord ${chordOn ? "on" : "off"}, entry ${entryOn ? "on" : "off"}`);
    }

    // The More menu, opened after the switch went off: it asks, and takes the entry away.
    host.stashable = true;
    await api.refreshStashAvailability().then(api.syncStashEntries);
    assert.equal(moreCollapse.hidden, false);
    host.stashable = false;
    moreMenu.hidden = true;
    asks.length = 0;
    await choose(moreBtn);
    assert.equal(moreMenu.hidden, false);
    assert.deepEqual(asks.map(ask => ask.kind), ["status"]);
    await settle();
    assert.equal(moreCollapse.hidden, true, "opened with the switch off, the entry is not there");

    // The context menu waits for the current answer before showing the entry.
    host.stashable = true;
    await api.refreshStashAvailability().then(api.syncStashEntries);
    api.showContextMenu(10, 10);
    await settle();
    assert.deepEqual([stashOf(context).hidden, stashOf(context).textContent], [false, "collapseNote"],
        "the same words as the More menu's entry");
    const menu = context.contextMenuEl;
    host.stashable = false;
    api.showContextMenu(10, 10);
    const reopened = context.contextMenuEl;
    assert.equal(stashOf(context).hidden, true, "a previous yes is not shown while waiting");
    await settle();
    assert.deepEqual([stashOf(context), stashOf(context).hidden], [reopened.children[0], true],
        "and the new answer takes the entry away from the menu that is open, not the one before it");
    assert.ok(menu.children[0].hidden === false, "a menu that was replaced is left as it was drawn");

    // A host that cannot answer is not a yes.
    host.stashable = true;
    host.statusError = "boom";
    api.showContextMenu(10, 10);
    await settle();
    assert.equal(stashOf(context).hidden, true);
});

test("choosing the entry runs it once and leaves whether it may to the host; while a hide is on its way the entry cannot be chosen", async () => {
    const {api, context, host, moreCollapse, moreBtn, moreMenu, asks, stashed} = setup();
    host.stashable = true;
    await api.refreshStashAvailability().then(api.syncStashEntries);
    api.showContextMenu(10, 10);
    await settle();
    const stash = stashOf(context);
    // The switch went off while this menu was open: whether it may is the host's to say when it runs the choice.
    host.stashable = false;
    asks.length = 0;
    await choose(stash);
    assert.deepEqual(asks, [], "the choice is not asked for again first");
    assert.deepEqual(stashed, [["note"]]);
    assert.equal(context.contextMenuEl, null, "and the menu is gone");

    // The More menu's entry is the same one.
    moreMenu.hidden = true;
    await choose(moreBtn);
    await settle();
    assert.equal(moreCollapse.hidden, true, "the switch is off: nothing to choose");
    host.stashable = true;
    await api.refreshStashAvailability().then(api.syncStashEntries);
    await choose(moreCollapse);
    assert.deepEqual(stashed, [["note"], ["note"]]);

    context.panelHideBusy = true;
    api.syncStashEntries();
    assert.equal(moreCollapse.disabled, true, "a hide is already on its way for this note");
});

test("the context menu is kept inside the note when the entry makes it taller", async () => {
    const {api, context, host} = setup();
    let release;
    host.statusGate = {promise: new Promise(resolve => { release = resolve; })};
    api.showContextMenu(150, 140);
    const menu = context.contextMenuEl;
    assert.deepEqual([menu.style.left, menu.style.top], ["58px", "88px"], "a menu at the note's corner is moved back in");
    host.stashable = true;
    release({stashable: true});
    await settle();
    assert.deepEqual([stashOf(context).hidden, menu.style.top], [false, "68px"], "taller now, it is placed again and stays inside");
});

test("an old answer cannot restore the entry after the window has been reused", async () => {
    const {api, context, host, moreCollapse, moreBtn, moreMenu} = setup();
    let release;
    host.statusGate = {promise: new Promise(resolve => { release = resolve; })};
    moreMenu.hidden = true;
    await choose(moreBtn);
    context.stickyGeneration++;
    host.statusGate = null;
    api.showContextMenu(10, 10);
    await settle();
    release({stashable: true});
    await settle();
    assert.equal(moreCollapse.hidden, true);
    assert.equal(stashOf(context).hidden, true);
});
