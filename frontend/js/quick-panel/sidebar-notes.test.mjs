import assert from "node:assert/strict";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The notes column of the Workbench (0.31.9): every note is on it, on the desktop
// or put away, and Sticky Manager from the tray, the main window or a desktop
// note arrives here. The host behind it is a recording stand-in. 0.31.10: a
// note's whole text is previewed from its card.
const panel = installPanel();
// The right column of the panel, and the preview of a note's text, as the page has them.
const aside = panel.byId.get("sidebar");
const imagesTab = panel.byId.get("sidebar-images");
const notesTab = panel.byId.get("sidebar-notes");
const list = panel.byId.get("sidebar-scroll");
const toggle = panel.byId.get("sidebar-toggle");
const notePane = panel.byId.get("note-preview");
const noteTitle = panel.byId.get("preview-note-title");
const noteBody = panel.byId.get("preview-note-body");
const noteClose = panel.byId.get("preview-note-close");

const note = (id, fields) => ({id, title: "", summary: "", color: "theme", visible: false, revision: 1, ...fields});
// One on the desktop with a body, one put away, one put away that never got text.
const notes = [
    note("a", {title: "买菜", summary: "鸡蛋 牛奶 韭菜", color: "yellow", visible: true}),
    note("b", {title: "周会", summary: "看板过一遍", color: "blue"}),
    note("c"),
];
// What each note holds, as `get_sticky_note` would answer for it: the entity is serialized in camelCase.
const bodies = {
    a: {id: "a", content: "买菜\n鸡蛋\n牛奶\n韭菜\n酱油\n虾仁\n韭菜洗净", visible: true, updatedAt: 1},
    b: {id: "b", content: "周会\n看板过一遍", visible: false, updatedAt: 1},
    c: {id: "c", content: "", visible: false, updatedAt: 1},
};
const calls = [];
const listeners = new Map();
let epoch = 1;
// What the host answers, until a test changes it.
const host = {tab: "images", notes, answer: null, editError: null, createError: null,
    created: note("new", {visible: true}), bodies, readError: null, removeError: null, removeAnswers: null};
globalThis.__TAURI__ = {
    core: {async invoke(command, args) {
        calls.push({command, args});
        switch (command) {
            case "quick_panel_sidebar":
                return host.answer ?? {tab: host.tab, images: [], visible_images: [], notes: host.notes, revision: 1, blocked: false};
            case "quick_panel_sidebar_edit":
                if (host.editError) throw host.editError;
                // When a test has the desktop do as asked, the list says where the note is now.
                if (host.mirrorEdits && ["show_note", "hide_note"].includes(args.edit.kind)) {
                    host.notes = host.notes.map(note => note.id !== args.edit.id ? note
                        : {...note, visible: args.edit.kind === "show_note"});
                }
                return null;
            case "get_sticky_note":
                if (host.readError) throw host.readError;
                return host.bodies[args.id] ?? null;
            case "create_sticky_note":
                if (host.createError) throw host.createError;
                return host.created;
            case "remove_sticky_note":
                if (host.removeError) throw host.removeError;
                return host.removeAnswers?.length ? host.removeAnswers.shift() : {kind: "removed"};
            default: return null;
        }
    }},
    event: {listen(name, handler) { listeners.set(name, handler); return Promise.resolve(() => {}); }},
};
// What the page has that the stand-in DOM does not.
Object.assign(globalThis, {
    addEventListener() {}, IntersectionObserver: class { observe() {} unobserve() {} disconnect() {} },
    CSS: {escape: value => String(value)},
});

const {createSidebar} = await import("./sidebar.js");
const {attachMenu} = await import("./menu.js");
const {EVENTS} = await import("../shared/event-names.js");
const {setLang} = await import("../i18n/index.js");
const view = await import("./view.js");

const sidebar = createSidebar({epoch: () => epoch});
// The entry module routes a right-click to the sidebar by the item it landed on.
const route = (id, event) => sidebar.menuItems(event.target.closest("[data-sidebar-item]")?.dataset.sidebarItem,
    {preview: !!event.target.closest(".qp-preview-pane")});
await attachMenu({state: () => ({epoch, layout: {revision: 1}}), itemsFor: route,
    isCurrent: value => value === epoch, allowed: () => epoch !== 0, onClose: sidebar.unlockPreview});

const status = panel.byId.get("status");
const feedback = panel.byId.get("feedback");
const card = id => list.querySelector(`[data-sidebar-item="note:${id}"]`);
const cards = () => [...list.querySelectorAll("[data-sidebar-item]")].map(node => node.dataset.sidebarItem);
const cardText = (id, tag) => card(id).querySelector(tag).textContent;
const focused = () => document.activeElement.dataset.sidebarItem ?? document.activeElement.getAttribute("id");
const edits = kind => calls.filter(call => call.command === "quick_panel_sidebar_edit")
    .map(call => call.args.edit).filter(edit => !kind || edit.kind === kind);
const asked = command => calls.filter(call => call.command === command).map(call => call.args);
const shown = () => calls.filter(call => call.command === "show_context_menu")
    .map(({args}) => ({...args, rows: JSON.parse(args.items)}));
const labels = rows => rows.map(row => row.separator ? null : row.label);
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
const notice = () => ({text: status.textContent, error: feedback.hasAttribute("data-error")});
/** Confirm the dialog the panel has open, as its confirm button does, and let what it started finish. */
async function confirm() {
    panel.byId.get("form").emit("submit");
    await settle();
    await settle();
}
/** Right-click `target` and wait for the menu: what the menu became. */
async function rightClick(target) {
    calls.length = 0;
    document.fire("contextmenu", {target});
    await settle();
    return shown().at(-1);
}
/** Choose the row labelled `label` in the menu it last opened on. */
async function choose(showing, label) {
    const row = showing.rows.findIndex(item => item.label === label);
    assert.ok(row !== -1, `the menu offers "${label}"`);
    listeners.get(EVENTS.CONTEXT_MENU_ACTION)({payload: {
        menuId: showing.rows[0].menuId, generation: showing.rows[0].generation, actionId: row}});
    await settle();
    await settle();
}
/** Open the panel on whatever the host has, then go to the notes. */
async function toNotes() {
    await sidebar.start(epoch);
    calls.length = 0;
    notesTab.emit("click");
    await settle();
    await settle();
    calls.length = 0;
}

test("every note is on the list with where it is; one without text is named; New note is on top", async () => {
    await toNotes();
    assert.deepEqual(cards(), ["note:a", "note:b", "note:c"], "on the desktop or put away makes no difference to the list");
    assert.deepEqual([cardText("a", "strong"), cardText("a", "small")], ["买菜", "仍在桌面 · 鸡蛋 牛奶 韭菜"]);
    assert.deepEqual([cardText("b", "strong"), cardText("b", "small")], ["周会", "已收起 · 看板过一遍"]);
    assert.deepEqual([cardText("c", "strong"), cardText("c", "small"), card("c").getAttribute("aria-label")],
        ["空白便签", "已收起", "空白便签 · 已收起"]);
    assert.ok(card("a").classList.contains("color-yellow") && card("c").classList.contains("color-theme"), "a note keeps its colour");
    const added = list.querySelector(".qp-add-note");
    assert.deepEqual([list.children[0], added.getAttribute("aria-label")], [added, "新建便签"]);

    // With nothing to list the way to a first note is said.
    host.notes = [];
    await sidebar.start(epoch);
    assert.deepEqual(cards(), []);
    assert.ok(list.querySelector("p").textContent === "还没有便签。");
    assert.equal(list.querySelector(".qp-add-note").getAttribute("aria-label"), "新建便签");
    host.notes = notes;
    await toNotes();

    setLang("en");
    try {
        await sidebar.start(epoch);
        assert.deepEqual([cardText("a", "small"), cardText("c", "strong"), cardText("c", "small"), list.querySelector(".qp-add-note").getAttribute("aria-label")],
            ["On desktop · 鸡蛋 牛奶 韭菜", "Blank note", "Hidden", "New note"]);
    } finally {
        setLang("zh");
        await toNotes();
    }
});

test("choosing a note asks the host for it: put away, it is shown where it was; on the desktop, the user is taken to its window", async () => {
    await toNotes();
    card("b").emit("click");
    await settle();
    await settle();
    assert.deepEqual(edits(), [{kind: "show_note", id: "b"}]);
    assert.deepEqual(notice(), {text: "", error: false}, "shown is not something to report");

    calls.length = 0;
    card("a").emit("click");
    await settle();
    await settle();
    assert.deepEqual(edits(), [{kind: "show_note", id: "a"}], "the same request: which it is, is the host's to tell");

    // Enter on the card is a click on it.
    card("c").focus();
    assert.equal(focused(), "note:c");
    calls.length = 0;
    card("c").emit("click");
    await settle();
    await settle();
    assert.deepEqual(edits(), [{kind: "show_note", id: "c"}]);
});

test("the menu offers a look first, then by where the note is the way into the list or back out of it, then the editor", async () => {
    await toNotes();
    const onDesktop = await rightClick(card("a"));
    assert.deepEqual(labels(onDesktop.rows), ["预览", "收起", "在编辑器中打开", null, "永久移除便签"]);
    await choose(onDesktop, "收起");
    assert.deepEqual(edits(), [{kind: "hide_note", id: "a"}]);

    const putAway = await rightClick(card("b"));
    assert.deepEqual(labels(putAway.rows), ["预览", "放到桌面", "在编辑器中打开", null, "永久移除便签"]);
    await choose(putAway, "放到桌面");
    assert.deepEqual(edits(), [{kind: "show_note", id: "b"}]);

    await choose(await rightClick(card("b")), "在编辑器中打开");
    assert.deepEqual(edits(), []);
    assert.deepEqual(asked("open_content_editor"), [{request: {source: {kind: "sticky", stickyId: "b"}}}]);

    setLang("en");
    try {
        assert.deepEqual(labels((await rightClick(card("a"))).rows),
            ["Preview", "Hide", "Open in editor", null, "Remove note permanently"]);
        assert.deepEqual(labels((await rightClick(card("b"))).rows),
            ["Preview", "Show on desktop", "Open in editor", null, "Remove note permanently"]);
    } finally {
        setLang("zh");
        await toNotes();
    }
});

test("New note makes a blank one and opens it on the desktop; the list has it when the host is read again", async () => {
    await toNotes();
    list.querySelector(".qp-add-note").emit("click");
    await settle();
    await settle();
    assert.deepEqual(asked("create_sticky_note"), [{content: "", color: null}], "empty: it is this run's draft, and closing it discards it");
    assert.deepEqual(asked("show_sticky_window_cmd"), [{stickyId: "new", atCursor: false}]);
    assert.deepEqual(notice(), {text: "", error: false});

    host.notes = [...notes, host.created];
    await sidebar.start(epoch);
    assert.deepEqual(cards(), ["note:a", "note:b", "note:c", "note:new"]);
    host.notes = notes;
    await toNotes();

    host.createError = "database is locked";
    list.querySelector(".qp-add-note").emit("click");
    await settle();
    await settle();
    assert.deepEqual([notice(), asked("show_sticky_window_cmd")], [{text: "便签未能新建，请重试。", error: true}, []],
        "nothing was created, so nothing is opened");
    host.createError = null;
});

test("Sticky Manager arrives at the notes: the tab is on show and the note it names has the keyboard, and the tab the panel opens on is left as it was", async () => {
    sidebar.hide();
    host.tab = "images";
    await sidebar.start(epoch, {kind: "sidebar_note", id: "a"});
    assert.deepEqual([notesTab.getAttribute("aria-pressed"), imagesTab.getAttribute("aria-pressed"), focused(), tab()],
        ["true", "false", "note:a", "notes"], "the list is on show and the note it named has the keyboard");
    // It does not make Notes the tab the panel opens on next time: that stays the user's own choice.
    assert.deepEqual(edits("tab"), []);

    // From the tray or the main window no note is named: the Notes tab has the keyboard.
    sidebar.hide();
    await sidebar.start(epoch, {kind: "sidebar_note", id: null});
    assert.deepEqual([focused(), tab(), edits("tab")], ["sidebar-notes", "notes", []]);

    // The note it named was discarded meanwhile: the tab, not a card that is not there.
    sidebar.hide();
    await sidebar.start(epoch, {kind: "sidebar_note", id: "gone"});
    assert.deepEqual([focused(), tab()], ["sidebar-notes", "notes"]);

    // Too narrow for the column beside the grid: it opens as a drawer, on the notes.
    sidebar.hide();
    globalThis.innerWidth = 300;
    sidebar.measure();
    assert.equal(aside.hidden, true);
    await sidebar.start(epoch, {kind: "sidebar_note", id: "b"});
    assert.deepEqual([aside.hidden, focused()], [false, "note:b"]);
    assert.equal(sidebar.escape(), true);
    assert.equal(aside.hidden, true);
    globalThis.innerWidth = 1280;
    sidebar.measure();
    await toNotes();
});

function tab() {
    return notesTab.getAttribute("aria-pressed") === "true" ? "notes" : "images";
}

test("notes do not depend on the sidebar file: they are listed, and can be worked, when it cannot be read", async () => {
    sidebar.hide();
    host.answer = {tab: "images", images: [], visible_images: [], notes, revision: 0, blocked: true, has_backup: false};
    await sidebar.start(epoch, {kind: "sidebar_note", id: null});
    assert.deepEqual(cards(), ["note:a", "note:b", "note:c"]);
    assert.ok(list.querySelector("p").textContent === "无法读取右栏数据。", "what became of the file is still said");
    await choose(await rightClick(card("a")), "收起");
    assert.deepEqual(edits(), [{kind: "hide_note", id: "a"}]);
    host.answer = null;
    await toNotes();
});

test("what the host refuses is said in so many words; a request from a session that has ended says nothing", async () => {
    await toNotes();
    for (const [error, text] of [["conflict", "便签已被其他入口修改，请重试。"], ["not_found", "便签已不存在。"],
        ["note_show_failed", "便签未能放到桌面，请重试。"], ["note_hide_failed", "便签未能收起，请重试。"]]) {
        host.editError = error;
        card("b").emit("click");
        await settle();
        await settle();
        assert.deepEqual([notice(), edits("show_note").length], [{text, error: true}, 1], error);
        host.editError = null;
        await toNotes();
    }

    view.feedback("");
    host.editError = "old_session";
    card("b").emit("click");
    await settle();
    await settle();
    assert.deepEqual([notice(), edits("show_note").length], [{text: "", error: false}, 1],
        "the request was made; the panel that asked is gone, so nobody is left to tell");
    host.editError = null;
});

// ── The preview of a note's text (0.31.10) ─────────────────────────────────

/** A few macrotasks for what does not wait on a timer. */
const soon = async () => { for (let i = 0; i < 4; i++) await new Promise(resolve => setImmediate(resolve)); };
const preview = () => [notePane.hidden, noteTitle.textContent, noteBody.dataset.state, noteBody.textContent];

test("hovering a note reads its whole text into the preview after a moment; nothing is asked of where the note is", async t => {
    await toNotes();
    t.mock.timers.enable({apis: ["setTimeout"]});
    // The dwell is the clipboard's full-text preview's: a line is not read for a pointer passing through.
    card("a").emit("pointerenter");
    t.mock.timers.tick(349);
    assert.deepEqual([notePane.hidden, asked("get_sticky_note")], [true, []]);
    t.mock.timers.tick(1);
    await soon();
    assert.deepEqual([asked("get_sticky_note"), preview()],
        [[{id: "a"}], [false, "买菜", "text", bodies.a.content]], "the whole text, not the summary");
    // The preview is the note its card is, as the context menu reads them.
    assert.deepEqual([notePane.dataset.sidebarItem, notePane.dataset.sidebarRevision === card("a").dataset.sidebarRevision],
        ["note:a", true]);
    // Looking is all it does: the list still has the summary, and the note stays where it is.
    assert.deepEqual([cardText("a", "small"), edits()], ["仍在桌面 · 鸡蛋 牛奶 韭菜", []]);
    // The pointer goes: the preview follows after a buffer, and keeps nothing of the text.
    card("a").emit("pointerleave");
    t.mock.timers.tick(239);
    assert.equal(notePane.hidden, false);
    t.mock.timers.tick(1);
    assert.deepEqual([notePane.hidden, noteBody.textContent, notePane.dataset.sidebarItem], [true, "", undefined]);
    // A note that never got text says so.
    card("c").emit("pointerenter");
    t.mock.timers.tick(350);
    await soon();
    assert.deepEqual(preview(), [false, "空白便签", "blank", "空白便签"]);
    card("c").emit("pointerleave");
    t.mock.timers.tick(240);
    t.mock.timers.reset();
});

test("Preview in the menu keeps the text on show; Escape hands the keyboard back to the card", async () => {
    await toNotes();
    card("b").focus();
    await choose(await rightClick(card("b")), "预览");
    await settle();
    assert.deepEqual([...preview(), focused()], [false, "周会", "text", bodies.b.content, "preview-note-close"],
        "the keyboard is in the preview, on its way out");
    // The pointer going does not close it, and the note is left where it is.
    card("b").emit("pointerleave");
    await settle();
    assert.deepEqual([notePane.hidden, edits()], [false, []]);
    assert.equal(sidebar.escape(), true, "the panel's own Escape closes the preview first");
    assert.deepEqual([notePane.hidden, noteBody.textContent, focused(), notePane.dataset.sidebarItem], [true, "", "note:b", undefined]);
    assert.equal(sidebar.escape(), false, "with nothing on show the Escape is somebody else's");

    // Its close button does the same.
    await choose(await rightClick(card("b")), "预览");
    await settle();
    noteClose.emit("click");
    assert.deepEqual([notePane.hidden, focused()], [true, "note:b"]);
});

test("a right-click in the preview is its note's menu, without offering the preview it is in", async () => {
    await toNotes();
    card("b").focus();
    await choose(await rightClick(card("b")), "预览");
    await settle();
    const inside = await rightClick(notePane);
    assert.deepEqual(labels(inside.rows), ["放到桌面", "在编辑器中打开", null, "永久移除便签"]);
    // Chosen there, it is the note's card the request is for. The preview stays: the
    // note only moved, its text is the same.
    host.mirrorEdits = true;
    try {
        await choose(inside, "放到桌面");
        assert.deepEqual([edits(), notePane.hidden], [[{kind: "show_note", id: "b"}], false]);
        await settle();
        assert.deepEqual([preview(), cardText("b", "small"), notePane.dataset.sidebarRevision === card("b").dataset.sidebarRevision],
            [[false, "周会", "text", bodies.b.content], "仍在桌面 · 看板过一遍", true], "and keeps being the note its card is");
    } finally {
        host.mirrorEdits = false;
        host.notes = notes;
        await toNotes();
    }
});

test("the keyboard reaches Preview: the menu a card's context key opens has it", async () => {
    await toNotes();
    card("a").focus();
    calls.length = 0;
    document.fire("keydown", {target: card("a"), key: "F10", shiftKey: true});
    await settle();
    const menu = shown().at(-1);
    assert.deepEqual([labels(menu.rows), menu.anchor],
        [["预览", "收起", "在编辑器中打开", null, "永久移除便签"], [0, 0]],
        "the menu opens at the card, for the keyboard");
    await choose(menu, "预览");
    await settle();
    assert.deepEqual(preview(), [false, "买菜", "text", bodies.a.content]);
    sidebar.escape();
    // The Menu key is the other way to it.
    calls.length = 0;
    document.fire("keydown", {target: card("a"), key: "ContextMenu"});
    await settle();
    assert.ok(labels(shown().at(-1).rows).includes("预览"));
    listeners.get(EVENTS.CONTEXT_MENU_CLOSED)({payload: {menuId: shown().at(-1).rows[0].menuId}});
    await settle();
});

test("a text that arrives after its column was left, the panel was closed, or the session ended shows nothing", async () => {
    // Each read is answered on the test's word.
    let answer;
    const pending = id => ({...bodies, [id]: new Promise(resolve => { answer = resolve; })});
    await toNotes();
    host.bodies = pending("a");
    card("a").focus();
    await choose(await rightClick(card("a")), "预览");
    await settle();
    assert.deepEqual([preview(), asked("get_sticky_note")], [[false, "买菜", "loading", "正在读取…"], [{id: "a"}]]);
    // The column was left for the images.
    imagesTab.emit("click");
    await settle();
    await settle();
    assert.equal(notePane.hidden, true);
    answer(bodies.a);
    await settle();
    assert.deepEqual([notePane.hidden, noteBody.textContent], [true, ""], "dropped");

    // The panel was closed and opened again while the text was on its way.
    host.bodies = pending("b");
    await toNotes();
    card("b").focus();
    await choose(await rightClick(card("b")), "预览");
    await settle();
    assert.equal(notePane.hidden, false);
    const before = epoch;
    sidebar.hide();
    epoch += 1;
    await sidebar.start(epoch);
    answer(bodies.b);
    await settle();
    assert.deepEqual([notePane.hidden, noteBody.textContent], [true, ""], "the panel that asked for it is gone");

    // The same by a session that has ended without the panel being closed: that is not
    // the one that asked, and the text is not shown over its card.
    host.bodies = pending("c");
    await toNotes();
    card("c").focus();
    await choose(await rightClick(card("c")), "预览");
    await settle();
    assert.equal(notePane.hidden, false);
    epoch += 1;
    answer(bodies.c);
    await settle();
    assert.deepEqual([...preview(), cardText("c", "small")], [false, "空白便签", "loading", "正在读取…", "已收起"],
        "nothing of the text arrives");
    host.bodies = bodies;
    sidebar.hide();
    await toNotes();
});

test("a note that changed while its text was on show is followed to the text it has now; one that went away closes the preview", async () => {
    await sidebar.listen();
    await toNotes();
    card("a").focus();
    await choose(await rightClick(card("a")), "预览");
    await settle();
    assert.equal(noteBody.textContent, bodies.a.content);
    // Edited on the desktop: the list says so, and the preview follows.
    host.bodies = {...bodies, a: {...bodies.a, content: bodies.a.content + "\n再买点葱", updatedAt: 2}};
    host.notes = [{...notes[0], revision: 2}, ...notes.slice(1)];
    const changed = () => new Promise(resolve => setTimeout(resolve, 60));
    listeners.get(EVENTS.STICKY_CONTENT_CHANGED)({payload: {id: "a"}});
    await changed();
    assert.deepEqual(preview(), [false, "买菜", "text", host.bodies.a.content]);
    // Deleted: there is no note to show, and the keyboard goes to the card that now
    // stands where its card did.
    host.notes = notes.slice(1);
    listeners.get(EVENTS.STICKY_DELETED)({payload: {id: "a"}});
    await changed();
    assert.deepEqual([notePane.hidden, noteBody.textContent, focused()], [true, "", "note:b"]);
    host.bodies = bodies;
    host.notes = notes;
    await toNotes();
});

test("a text that is not what the list says is there is not shown: the list is read again", async () => {
    await toNotes();
    // The note moved on since the list was read.
    host.bodies = {...bodies, b: {...bodies.b, content: "周会\n看板过一遍\n下周再说", updatedAt: 9}};
    card("b").focus();
    await choose(await rightClick(card("b")), "预览");
    await settle();
    assert.deepEqual([preview(), asked("quick_panel_sidebar").length, edits()],
        [[false, "周会", "loading", "正在读取…"], 1, []], "neither text is put over a card that says another; the list is read again");
    // The list comes back with the note as it is, and the preview follows it.
    host.notes = [notes[0], {...notes[1], summary: "看板过一遍 下周再说", revision: 9}, notes[2]];
    await sidebar.start(epoch);
    await settle();
    assert.deepEqual(preview(), [false, "周会", "text", host.bodies.b.content]);
    host.bodies = bodies;
    host.notes = notes;
    sidebar.escape();
    await toNotes();
});


test("removing a note permanently is confirmed twice when the host says the body moved, and the keyboard falls to what took its place", async () => {
    await toNotes();
    card("b").focus();
    await rightClick(card("b"));
    await settle();
    // The last row is the removal, on its own behind a line.
    await choose(shown().at(-1), "永久移除便签");
    assert.equal(panel.byId.get("dialog").open, true, "removal is confirmed first");
    assert.match(panel.byId.get("dialog-body").querySelector("p").textContent, /周会 · 看板过一遍/,
        "the confirm says what the note holds");

    // Cancelling asks the host nothing.
    panel.byId.get("dialog-actions").children[0].emit("click");
    await settle();
    assert.equal(panel.byId.get("dialog").open, false);
    assert.deepEqual(asked("remove_sticky_note"), []);

    await rightClick(card("b"));
    await choose(shown().at(-1), "永久移除便签");
    host.removeAnswers = [{kind: "needs_reconfirm", revision: 9, summary: "新版摘要"}];
    await confirm();
    assert.deepEqual(asked("remove_sticky_note"),
        [{id: "b", expectedUpdatedAt: 1, reconfirmed: false}]);
    assert.equal(panel.byId.get("dialog").open, true, "the host's answer asks for another look");
    assert.match(panel.byId.get("dialog-body").querySelector("p").textContent, /新版摘要/,
        "the second confirm says what the note now holds");
    host.notes = [notes[0], notes[2]];
    await confirm();
    assert.deepEqual(asked("remove_sticky_note")[1],
        {id: "b", expectedUpdatedAt: 9, reconfirmed: true});
    assert.equal(panel.byId.get("dialog").open, false, "removed at last");
    assert.deepEqual(cards(), ["note:a", "note:c"]);
    assert.equal(focused(), "note:c", "the card now at its place has the keyboard");
});

test("a removal the host refuses is said in the dialog it was confirmed in, and the list stays", async () => {
    host.notes = notes;
    await toNotes();
    host.removeError = {code: "conflict", message: "便签已被修改，请重试", retryable: true};
    try {
        await rightClick(card("b"));
        await choose(shown().at(-1), "永久移除便签");
        await confirm();
        assert.equal(panel.byId.get("dialog").open, true);
        assert.equal(panel.byId.get("dialog-message").textContent, "便签已被其他入口修改，请重试。");
        assert.deepEqual(cards(), ["note:a", "note:b", "note:c"], "nothing moved");
    } finally {
        host.removeError = null;
    }
});

test("a retry displays the refreshed revision before removing it", async () => {
    host.notes = notes;
    await toNotes();
    try {
        await choose(await rightClick(card("b")), "永久移除便签");
        host.removeError = {code: "conflict"};
        host.notes = [notes[0], {...notes[1], title: "更新后的会议", revision: 4}, notes[2]];
        await confirm();
        assert.deepEqual(asked("remove_sticky_note"), [{id: "b", expectedUpdatedAt: 1, reconfirmed: false}]);
        host.removeError = null;
        await confirm();
        assert.equal(asked("remove_sticky_note").length, 1, "the refreshed revision has not been confirmed yet");
        assert.match(panel.byId.get("dialog-body").querySelector("p").textContent, /更新后的会议/);
        host.notes = [notes[0], notes[2]];
        await confirm();
        assert.deepEqual(asked("remove_sticky_note").at(-1), {id: "b", expectedUpdatedAt: 4, reconfirmed: false});
    } finally {
        host.removeError = null;
        host.notes = notes;
    }
});
