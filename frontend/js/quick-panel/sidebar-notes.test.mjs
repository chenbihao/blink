import assert from "node:assert/strict";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The notes column of the Quick Panel (0.31.9): every note is on it, on the
// desktop or put away, and Sticky Manager from the tray, the main window or a
// desktop note arrives here. The host behind it is a recording stand-in.
const panel = installPanel();
const add = (id, tag = "div", parent = panel.body) => {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    parent.append(node);
    panel.byId.set(id, node);
    return node;
};
// The right column of the panel, laid out as the page has it.
const aside = add("sidebar", "aside");
const tabs = add("sidebar-tabs", "div", aside);
const imagesTab = add("sidebar-images", "button", tabs);
const notesTab = add("sidebar-notes", "button", tabs);
const list = add("sidebar-scroll", "div", aside);
const toggle = add("sidebar-toggle", "button");
const previewPane = add("image-preview", "section");
previewPane.hidden = true;
const header = add("", "header", previewPane);
add("preview-image-title", "strong", header);
add("preview-image-close", "button", header);
add("preview-image-frame", "div", previewPane);
add("preview-image-actions", "footer", previewPane);

const note = (id, fields) => ({id, title: "", summary: "", color: "theme", visible: false, ...fields});
// One on the desktop with a body, one put away, one put away that never got text.
const notes = [
    note("a", {title: "买菜", summary: "鸡蛋 牛奶 韭菜", color: "yellow", visible: true}),
    note("b", {title: "周会", summary: "看板过一遍", color: "blue"}),
    note("c"),
];
const calls = [];
const listeners = new Map();
let epoch = 1;
// What the host answers, until a test changes it.
const host = {tab: "images", notes, answer: null, editError: null, createError: null,
    created: note("new", {visible: true})};
globalThis.__TAURI__ = {
    core: {async invoke(command, args) {
        calls.push({command, args});
        switch (command) {
            case "quick_panel_sidebar":
                return host.answer ?? {tab: host.tab, images: [], visible_images: [], notes: host.notes, revision: 1, blocked: false};
            case "quick_panel_sidebar_edit":
                if (host.editError) throw host.editError;
                return null;
            case "create_sticky_note":
                if (host.createError) throw host.createError;
                return host.created;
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
    {preview: !!event.target.closest("#image-preview")});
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

test("the menu offers, by where the note is, the way into the list or back out of it, then the editor", async () => {
    await toNotes();
    const onDesktop = await rightClick(card("a"));
    assert.deepEqual(labels(onDesktop.rows), ["收起", "在编辑器中打开"]);
    await choose(onDesktop, "收起");
    assert.deepEqual(edits(), [{kind: "hide_note", id: "a"}]);

    const putAway = await rightClick(card("b"));
    assert.deepEqual(labels(putAway.rows), ["放到桌面", "在编辑器中打开"]);
    await choose(putAway, "放到桌面");
    assert.deepEqual(edits(), [{kind: "show_note", id: "b"}]);

    await choose(await rightClick(card("b")), "在编辑器中打开");
    assert.deepEqual(edits(), []);
    assert.deepEqual(asked("open_content_editor"), [{request: {source: {kind: "sticky", stickyId: "b"}}}]);

    setLang("en");
    try {
        assert.deepEqual(labels((await rightClick(card("a"))).rows), ["Hide", "Open in editor"]);
        assert.deepEqual(labels((await rightClick(card("b"))).rows), ["Show on desktop", "Open in editor"]);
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
