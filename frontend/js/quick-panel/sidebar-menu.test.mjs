import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// A stashed image's menu is drawn by three real modules: the sidebar that
// builds it, the menu that shows it, and the shared adapter that runs a content
// action. The host behind them is a recording stand-in.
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
add("sidebar-notes", "button", tabs);
const list = add("sidebar-scroll", "div", aside);
const toggle = add("sidebar-toggle", "button");
const previewPane = add("image-preview", "section");
previewPane.hidden = true;
const header = add("", "header", previewPane);
add("preview-image-title", "strong", header);
const closeButton = add("preview-image-close", "button", header);
const frame = add("preview-image-frame", "div", previewPane);
add("preview-image-actions", "footer", previewPane);

const image = {id: 7, version: 3, width: 640, height: 480, saved_at: 1764573600000};
const copy = (id, version = 1) => ({...image, id, version});
// The menu wire, as the Rust catalog serializes it: `panel` is what the Quick Panel is answered.
const fixture = JSON.parse(readFileSync(new URL("../shared/fixtures/content-actions-image.json", import.meta.url), "utf8"));
const source = {kind: "panel_image", id: 7, version: 3};
const calls = [];
const listeners = new Map();
let epoch = 1;
// What the host answers, until a test changes it.
const host = {images: [image], visible: [], actions: fixture.panel.zh, outcome: {kind: "done", message: "已保存到剪贴板"},
    failure: null, copyFailure: null, sidebar: null};
const sidebarView = () => ({tab: "images", images: host.images, visible_images: host.visible, notes: [], revision: 1, blocked: false});
globalThis.__TAURI__ = {
    core: {async invoke(command, args) {
        calls.push({command, args});
        switch (command) {
            case "quick_panel_sidebar":
                if (typeof host.sidebar === "function") throw host.sidebar();
                return host.sidebar ?? sidebarView();
            case "content_actions":
                if (typeof host.actions === "function") throw host.actions();
                return host.actions;
            case "run_content_action":
                if (host.failure) throw host.failure;
                return host.outcome;
            case "copy_to_clipboard":
                if (host.copyFailure) throw host.copyFailure;
                return null;
            case "quick_panel_image": return new Uint8Array([137, 80]);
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
await sidebar.start(epoch);

const status = panel.byId.get("status");
const statusActions = panel.byId.get("status-actions");
const feedback = panel.byId.get("feedback");
const card = (id = 7) => list.querySelector(`[data-sidebar-item="image:${id}"]`);
const cards = () => list.querySelectorAll("[data-sidebar-item]").map(node => node.dataset.sidebarItem);
const focused = () => document.activeElement.dataset.sidebarItem ?? document.activeElement.getAttribute("id");
// The line in the list the keyboard is in, if it is in one.
const focusedNotice = () => document.activeElement.closest("[data-sidebar-notice]")?.dataset.sidebarNotice;
const shown = () => calls.filter(call => call.command === "show_context_menu")
    .map(({args}) => ({...args, rows: JSON.parse(args.items)}));
const ran = () => calls.filter(call => call.command === "run_content_action").map(call => call.args);
const acted = () => calls.filter(call => call.command === "quick_panel_image_action").map(call => call.args);
const labels = rows => rows.map(row => row.separator ? null : row.label);
const settled = rows => rows.filter(row => !row.separator).length * 31 + rows.filter(row => row.separator).length * 9 + 14;
// A macrotask: every promise the menu chained up to now has settled.
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
let latest;
/** Right-click `target` and wait for the catalog: what the menu opened with, and what it became. */
async function rightClick(target) {
    calls.length = 0;
    document.fire("contextmenu", {target});
    await settle();
    const [first, filled] = shown();
    latest = filled;
    return {first, filled};
}
/** Ask for the menu from the keyboard, on what has the keyboard or on `target`. */
async function keyboardMenu(target) {
    calls.length = 0;
    document.fire("keydown", {target, key: "ContextMenu"});
    await settle();
    const [first, filled] = shown();
    latest = filled;
    return {first, filled};
}
const click = (showing, actionId) => listeners.get(EVENTS.CONTEXT_MENU_ACTION)({payload: {
    menuId: showing.rows[0].menuId, generation: showing.rows[0].generation, actionId}});
/** Choose the row labelled `label` in the menu it last settled on. */
async function choose(label) {
    const row = latest.rows.findIndex(item => item.label === label);
    assert.ok(row !== -1, `the menu offers "${label}"`);
    click(latest, row);
    await settle();
}
/** Dismiss the menu it last settled on, as the menu window does when it is closed without a choice. */
const dismissMenu = () => listeners.get(EVENTS.CONTEXT_MENU_CLOSED)({payload: {menuId: latest.rows[0].menuId}});
/** The notice at the foot of the panel: its text, whether it is a failure, and the buttons it offers. */
const notice = () => ({text: status.textContent, error: feedback.hasAttribute("data-error"),
    actions: statusActions.children.map(button => button.getAttribute("aria-label"))});
// A line said in the list itself, by what it is about.
const rowOf = name => list.querySelector(`[data-sidebar-notice="${name}"]`);
const said = name => rowOf(name)?.querySelector("p").textContent;
/** Put the images back, with nothing said and no recognition kept, for the test that follows. */
async function restore(images = [image]) {
    host.images = images;
    host.visible = [];
    host.sidebar = null;
    host.actions = fixture.panel.zh;
    host.outcome = {kind: "done", message: "已保存到剪贴板"};
    host.failure = null;
    view.feedback("");
    await sidebar.start(epoch);
}
/** Confirm the dialog the panel has open, as its confirm button does, and let what it started finish. */
async function confirm() {
    panel.byId.get("form").emit("submit");
    await settle();
    await settle();
}

test("a stashed image's menu is the panel's own items, the catalog's rows, then the one that removes it — all in words", async () => {
    const {first, filled} = await rightClick(card());
    // The menu opens at once; only the content section waits for the catalog.
    assert.deepEqual(labels(first.rows), ["预览", "钉回桌面", null, "正在加载操作…", null, "从暂存移除"]);
    assert.equal(first.rows[3].disabled, true, "the placeholder cannot be chosen");
    assert.equal(first.height, settled(first.rows), "the window is sized for its rows and lines");
    assert.ok(first.rows.every(row => row.separator || row.icon === undefined), "no row carries an icon");

    const rows = filled.rows.filter(row => !row.separator);
    assert.deepEqual(rows.map(row => [row.label, row.key]), [
        ["预览", "preview"], ["钉回桌面", "desktop"],
        ...fixture.panel.zh.map(({id, title}) => [title, id]),
        ["从暂存移除", "remove"],
    ], "every row is named by what it does, wherever in the menu it has moved to");
    assert.deepEqual(filled.rows.map(row => !!row.separator),
        [false, false, true, false, true, false, true, false, true, false, false, true, false],
        "sections are told apart by a line; none leads, trails or doubles");
    assert.equal(filled.rows.at(-1).danger, true);
    assert.equal(filled.height, settled(filled.rows));
    // The window is as wide as its longest line needs, and no wider than a line can be let be.
    const longest = Math.max(...rows.map(({label}) => label.length * 13 + 48));
    assert.deepEqual([first.width, filled.width], [Math.max(174, "正在加载操作…".length * 13 + 48), Math.min(330, Math.max(174, longest))]);
    assert.equal(filled.rows[0].menuId, first.rows[0].menuId, "the catalog fills the menu that opened");
    assert.ok(filled.rows[0].generation > first.rows[0].generation, "a click meant for the placeholder is a click on an old generation");
    assert.deepEqual([filled.rows[0].keyboard, filled.panelEpoch], [false, 1]);
});

test("the catalog is the backend's to write: in English the content rows follow it", async () => {
    setLang("en");
    try {
        host.actions = fixture.panel.en;
        const {first, filled} = await rightClick(card());
        assert.deepEqual(labels(first.rows), ["Preview", "Pin back to desktop", null, "Loading actions…", null, "Remove stashed copy"]);
        assert.deepEqual(labels(filled.rows), ["Preview", "Pin back to desktop", null, "Edit Image", null, "Recognize Text", null,
            "Ask AI", null, "Save to Clipboard", "Save As…", null, "Remove stashed copy"]);
    } finally {
        setLang("zh");
        host.actions = fixture.panel.zh;
    }
});

test("an image shown on the desktop is offered a way back to that image", async () => {
    host.visible = [7];
    try {
        await sidebar.start(epoch);
        const {filled} = await rightClick(card());
        assert.deepEqual(labels(filled.rows).slice(0, 2), ["预览", "聚焦桌面钉图"]);
    } finally {
        host.visible = [];
        await sidebar.start(epoch);
    }
});

test("from inside the preview the same content actions are offered, and no way to preview what is on show", async () => {
    // A hover shows the preview without locking it on screen; a click would.
    card().emit("pointerenter");
    await wait(240);
    assert.deepEqual([previewPane.dataset.sidebarItem, previewPane.dataset.sidebarRevision], ["image:7", "3"],
        "the preview carries the identity of the image it shows");

    const {filled} = await rightClick(frame);
    // The menu window takes the pointer off the preview: the image stays on show while the menu is about it.
    previewPane.emit("pointerleave");
    await wait(300);
    assert.equal(previewPane.hidden, false, "the preview outlives the hover that showed it");
    assert.equal(previewPane.dataset.sidebarItem, "image:7");
    assert.deepEqual(labels(filled.rows), ["钉回桌面", null, "编辑图片", null, "识别文字", null, "问 AI", null,
        "保存到剪贴板", "另存为…", null, "从暂存移除"]);
    await choose("识别文字");
    assert.deepEqual(ran(), [{source, actionId: "image.ocr"}], "the action names the image by id and version, never by bytes");

    // With the menu done the preview is back to hover closing: it closes by itself.
    await wait(300);
    assert.equal(previewPane.hidden, true, "the preview closes once the menu is done and the pointer is away");
    assert.equal(previewPane.dataset.sidebarItem, undefined);
});

test("a menu dismissed while the pointer is away closes the preview like a hover, and hovering works again", async () => {
    card().emit("pointerenter");
    await wait(240);
    await rightClick(frame);
    previewPane.emit("pointerleave");
    dismissMenu();
    await wait(300);
    assert.equal(previewPane.hidden, true, "dismissed, the menu no longer holds the preview on show");
    assert.equal(previewPane.dataset.sidebarItem, undefined);

    card().emit("pointerenter");
    await wait(240);
    assert.equal(previewPane.hidden, false, "hovering opens previews again after a menu was dismissed");
    assert.equal(previewPane.dataset.sidebarItem, "image:7");
    previewPane.emit("pointerleave");
    await wait(300);
    assert.equal(previewPane.hidden, true, "the reopened preview closes like a hover too");
});

test("a preview opened by click keeps its lock after the menu on it ends", async () => {
    card().emit("click");
    await settle();
    assert.equal(previewPane.hidden, false, "a click locks the preview on screen");
    await rightClick(frame);
    previewPane.emit("pointerleave");
    await choose("识别文字");
    await wait(300);
    assert.equal(previewPane.hidden, false, "a locked preview outlives the menu that was opened on it");
    assert.equal(previewPane.dataset.sidebarItem, "image:7");
    // The close button is still the way out of a preview the user opened by click.
    closeButton.emit("click");
    assert.equal(previewPane.hidden, true);
    assert.equal(previewPane.dataset.sidebarItem, undefined);
    await restore();
});

test("recognized text goes to the clipboard whole; the list keeps one line of it with a way into the editor, where no notice covers it", async () => {
    const editSource = {kind: "capability_result", capabilityId: "ocr_image"};
    host.outcome = {kind: "text", text: "  第一行\n\n第二行  ", message: "已识别文字并复制", edit_source: editSource};
    await rightClick(card());
    await choose("识别文字");
    assert.deepEqual(calls.find(call => call.command === "copy_to_clipboard").args, {text: "  第一行\n\n第二行  "});
    assert.equal(said("recognized"), "已识别文字并复制：第一行 第二行");
    assert.deepEqual(notice(), {text: "", error: false, actions: []}, "it is kept with the images, not said at the foot of the panel");
    rowOf("recognized").querySelector("button").emit("click");
    await settle();
    assert.deepEqual(calls.find(call => call.command === "open_content_editor").args,
        {request: {body: "  第一行\n\n第二行  ", source: editSource}}, "the editor is told where the text came from");

    // Something else is said at the foot: the recognition is still where it was.
    host.outcome = {kind: "done", message: "已保存到剪贴板"};
    await rightClick(card());
    await choose("保存到剪贴板");
    assert.deepEqual(notice(), {text: "已保存到剪贴板", error: false, actions: []});
    assert.equal(said("recognized"), "已识别文字并复制：第一行 第二行");
});

test("a long recognition is cut to one line; a hint is kept; nothing recognized is said plainly, copies nothing and replaces what was", async () => {
    const editSource = {kind: "capability_result", capabilityId: "ocr_image"};
    host.outcome = {kind: "text", text: "一".repeat(60), hint: "置信度 92%", message: "已识别文字并复制", edit_source: editSource};
    await rightClick(card());
    await choose("识别文字");
    assert.equal(said("recognized"), "已识别文字并复制（置信度 92%）：" + "一".repeat(40) + "…");
    // No source to edit from: the line is there, with no button that would lead nowhere.
    assert.equal(rowOf("recognized").querySelectorAll("button").length, 1);

    host.outcome = {kind: "text", text: "hello", message: "已识别文字并复制"};
    await rightClick(card());
    await choose("识别文字");
    assert.equal(rowOf("recognized").querySelectorAll("button").length, 0, "without a source there is no way into the editor");

    host.outcome = {kind: "text", text: "  \n ", message: "没有识别到文字", edit_source: editSource};
    await rightClick(card());
    calls.length = 0;
    await choose("识别文字");
    assert.ok(!calls.some(call => call.command === "copy_to_clipboard"), "there is nothing to copy");
    assert.deepEqual(notice(), {text: "没有识别到文字", error: false, actions: []});
    assert.ok(rowOf("recognized") === null, "a recognition that found nothing replaces the one before it");
});

test("a clipboard failure keeps the recognition beside the image and retries only the copy", async () => {
    const editSource = {kind: "capability_result", capabilityId: "ocr_image"};
    const text = "第一行\n第二行";
    host.outcome = {kind: "text", message: "已识别文字并复制", text, edit_source: editSource};
    host.copyFailure = new Error("clipboard in use");
    await rightClick(card());
    await choose("识别文字");
    assert.equal(said("recognized"), "写入剪贴板失败：第一行 第二行");
    const [retry, edit] = rowOf("recognized").querySelectorAll("button");
    assert.equal(retry.getAttribute("aria-label"), "重试复制");
    edit.emit("click");
    await settle();
    assert.deepEqual(calls.find(call => call.command === "open_content_editor").args.request, {body: text, source: editSource});
    host.copyFailure = null;
    retry.emit("click");
    await settle();
    assert.deepEqual(calls.filter(call => call.command === "copy_to_clipboard").map(call => call.args.text), [text, text]);
    assert.equal(ran().length, 1);
    assert.equal(said("recognized"), "已识别文字并复制：第一行 第二行");
});

test("in English the line takes its punctuation from the interface language", async () => {
    view.feedback("");
    setLang("en");
    host.actions = fixture.panel.en;
    try {
        host.outcome = {kind: "text", text: "hello", hint: "Windows OCR", message: "Recognized Text and copied",
            edit_source: {kind: "capability_result", capabilityId: "ocr_image"}};
        await rightClick(card());
        await choose("Recognize Text");
        assert.equal(said("recognized"), "Recognized Text and copied (Windows OCR): hello");
        assert.equal(rowOf("recognized").querySelector("button").getAttribute("aria-label"), "Edit");

        // A text result from another action, with no source to edit from: the line says so, without a button.
        host.outcome = {kind: "text", text: "hello", message: "Transcription copied"};
        await rightClick(card());
        await choose("Save to Clipboard");
        assert.equal(said("recognized"), "Transcription copied: hello");
        assert.equal(rowOf("recognized").querySelectorAll("button").length, 0);
    } finally {
        setLang("zh");
        host.actions = fixture.panel.zh;
        await restore();
    }
});

test("a recognition stays with the image it came from: a copy that changed, or leaving the images, takes it", async () => {
    const editSource = {kind: "capability_result", capabilityId: "ocr_image"};
    host.outcome = {kind: "text", text: "hello", message: "已识别文字并复制", edit_source: editSource};
    await rightClick(card());
    await choose("识别文字");
    assert.ok(rowOf("recognized"));
    // The keyboard is on its button when the list is drawn again: it stays there.
    rowOf("recognized").querySelector("button").focus();
    host.visible = [7];
    await sidebar.start(epoch);
    assert.equal(focusedNotice(), "recognized");

    // The image was staged again while the panel was open: what was recognized belongs to the copy that was.
    host.images = [{...image, version: 4}];
    await sidebar.start(epoch);
    assert.ok(rowOf("recognized") === null, "a copy that changed is another image");

    host.images = [image];
    await sidebar.start(epoch);
    await rightClick(card());
    await choose("识别文字");
    assert.ok(rowOf("recognized"));
    panel.byId.get("sidebar-notes").emit("click");
    assert.ok(rowOf("recognized") === null, "leaving the images leaves the recognition");
    imagesTab.emit("click");
    assert.ok(rowOf("recognized") === null, "coming back to the images does not bring it back");
    await restore();
});

test("an action whose result is another window hands over and the panel steps aside; a finished one only says so", async () => {
    host.outcome = {kind: "handoff"};
    await rightClick(card());
    calls.length = 0;
    const before = notice();
    await choose("编辑图片");
    assert.deepEqual(calls.filter(call => call.command === "quick_panel_hide").map(call => call.args), [{epoch: 1}]);
    assert.deepEqual(notice(), before, "a handover has nothing to report in the panel");

    // What the catalog says for a finished action, not the capability's own summary.
    host.outcome = {kind: "done", message: "已另存为"};
    await rightClick(card());
    calls.length = 0;
    await choose("另存为…");
    assert.deepEqual(calls.map(call => call.command), ["run_content_action"], "nothing else is asked of the host");
    assert.deepEqual(ran(), [{source, actionId: "image.save_as"}]);
    assert.deepEqual(notice(), {text: "已另存为", error: false, actions: []});
});

test("an action belongs to the panel session it started in: a result that lands after the panel was closed and reopened neither hides the new panel nor speaks in it", async () => {
    /** Choose a content row of the panel's current session. Its action stays unanswered;
     *  meanwhile the panel is closed and opened again as the next session. */
    async function chooseThenReopen(label, actionId) {
        let resolve, reject;
        host.outcome = new Promise((yes, no) => { resolve = yes; reject = no; });
        await rightClick(card());
        await choose(label);
        assert.deepEqual(ran().map(args => args.actionId), [actionId], "the action was started by the session that chose it");
        sidebar.hide();
        epoch += 1;
        await sidebar.start(epoch);
        calls.length = 0;
        return {
            async answer(outcome) { resolve(outcome); await settle(); },
            async fail(error) { reject(error); await settle(); },
        };
    }
    const hides = () => calls.filter(call => call.command === "quick_panel_hide").map(call => call.args);

    // The window that took over is the old session's business: the panel on screen now stays.
    let pending = await chooseThenReopen("编辑图片", "image.edit");
    await pending.answer({kind: "handoff"});
    assert.deepEqual(hides(), [], "the old action does not hide the panel that has since been reopened");

    // Nor does a result or a failure of the old session show up in the new one.
    const before = notice();
    pending = await chooseThenReopen("另存为…", "image.save_as");
    await pending.answer({kind: "done", message: "已另存为"});
    assert.deepEqual(notice(), before, "a result of the old session is not reported in the new one");
    pending = await chooseThenReopen("另存为…", "image.save_as");
    await pending.fail({code: "action_unavailable", message: "另存为…当前不可用", retryable: false});
    assert.deepEqual(notice(), before, "a failure of the old session is not reported in the new one either");
    pending = await chooseThenReopen("识别文字", "image.ocr");
    await pending.answer({kind: "text", message: "已识别文字并复制", text: "old"});
    assert.ok(!calls.some(call => call.command === "copy_to_clipboard"));
    assert.equal(rowOf("recognized"), null);

    // What lands while its own session is still on is acted on as before.
    host.outcome = {kind: "handoff"};
    await rightClick(card());
    calls.length = 0;
    await choose("编辑图片");
    assert.deepEqual(hides(), [{epoch}], "the panel steps aside for the window that took over");
    host.outcome = {kind: "done", message: "已保存到剪贴板"};
});

test("what did not run is said: the backend's reason, or that the panel's contents moved on; closing a dialog is not a failure", async () => {
    host.failure = {code: "action_unavailable", message: "另存为…当前不可用", retryable: false};
    await rightClick(card());
    await choose("另存为…");
    assert.deepEqual(notice(), {text: "操作未能完成：另存为…当前不可用", error: true, actions: []});

    host.failure = {code: "not_found", message: "内容不存在或已删除", detail: {reason: "content_missing"}};
    await rightClick(card());
    await choose("编辑图片");
    assert.deepEqual(notice(), {text: "右栏内容已更新，请重试。", error: true, actions: []});

    // Closing the save dialog is a choice, not a failure: nothing new is said.
    const before = notice();
    host.failure = {code: "cancelled", message: "已取消"};
    await rightClick(card());
    await choose("另存为…");
    assert.deepEqual(notice(), before);
    host.failure = null;
});

test("a catalog that cannot be read leaves a row that says so and cannot be chosen; an empty one leaves no lines behind", async () => {
    host.actions = () => ({code: "internal_error", message: "目录读取失败"});
    let {filled} = await rightClick(card());
    assert.deepEqual(filled.rows.filter(row => !row.separator).map(row => [row.label, !!row.disabled]),
        [["预览", false], ["钉回桌面", false], ["操作加载失败", true], ["从暂存移除", false]]);

    host.actions = [];
    ({filled} = await rightClick(card()));
    assert.deepEqual(labels(filled.rows), ["预览", "钉回桌面", null, "从暂存移除"]);
    host.actions = fixture.panel.zh;
});

test("a click from before the catalog arrived runs nothing, and neither does one for an image that has changed or a menu that was replaced", async () => {
    calls.length = 0;
    document.fire("contextmenu", {target: card()});
    await settle();
    const [first, filled] = shown();
    // Under the placeholder this position is nothing; by now it is "编辑图片".
    click(first, 3);
    await settle();
    assert.equal(ran().length, 0, "the click is on a generation that is no longer shown");

    // A click closes the menu whatever it does, so each case opens the menu again.
    card().dataset.sidebarRevision = "4";
    click(filled, 3);
    await settle();
    assert.equal(ran().length, 0, "the card is not the image the menu was opened on");

    // Another right-click replaced the menu: a click on the old one is nobody's.
    card().dataset.sidebarRevision = "3";
    const replaced = await rightClick(card());
    const again = await rightClick(card());
    calls.length = 0;
    click(replaced.filled, 3);
    await settle();
    assert.equal(ran().length, 0, "a menu that has been replaced no longer acts");
    click(again.filled, 3);
    await settle();
    assert.deepEqual(ran(), [{source, actionId: "image.edit"}]);
});

test("a catalog that arrives after the menu is closed shows nothing again", async () => {
    let release;
    host.actions = new Promise(resolve => { release = resolve; });
    calls.length = 0;
    document.fire("contextmenu", {target: card()});
    await settle();
    assert.equal(shown().length, 1);
    document.fire("pointerdown", {target: panel.body});
    release(fixture.panel.zh);
    await settle();
    assert.equal(shown().length, 1, "the closed menu is not shown again");
    assert.ok(calls.some(call => call.command === "hide_context_menu"));
    host.actions = fixture.panel.zh;
});

test("a sidebar that cannot be read again keeps its list and the keyboard's place, says so beside it and offers to try again", async () => {
    await restore([image, copy(8), copy(9)]);
    card(8).focus();
    host.sidebar = () => ({code: "internal_error", message: "文件被占用"});
    await sidebar.start(epoch);
    assert.deepEqual(cards(), ["image:7", "image:8", "image:9"], "what was on show stays on show");
    assert.equal(focused(), "image:8", "and the keyboard stays on the same card");
    assert.equal(said("stale"), "右栏刷新失败，显示的可能不是最新内容。");
    assert.equal(rowOf("stale").querySelectorAll("button").length, 1, "with one way to try again");
    assert.deepEqual(notice(), {text: "", error: false, actions: []}, "it is said where the list is, not at the foot of the panel");

    // Read again and still not had: nothing is drawn again, and the keyboard is not moved.
    rowOf("stale").querySelector("button").focus();
    await sidebar.start(epoch);
    assert.equal(focusedNotice(), "stale");
    // Drawn again for another reason, the line is still there and still has the keyboard.
    sidebar.render(true);
    assert.equal(list.querySelectorAll('[data-sidebar-notice="stale"]').length, 1);
    assert.equal(focusedNotice(), "stale");

    // Read again and it is: the line goes.
    host.sidebar = null;
    rowOf("stale").querySelector("button").emit("click");
    await settle();
    await settle();
    assert.ok(rowOf("stale") === null, "read again, the line is gone");
    assert.equal(document.activeElement, imagesTab, "focus returns to the tab after the retry button disappears");
    await restore();
});

test("an initial sidebar read error keeps its retry when the panel redraws", async () => {
    sidebar.hide();
    host.sidebar = () => ({code: "internal_error", message: "文件被占用"});
    await sidebar.start(epoch);
    sidebar.render(true);
    assert.equal(cards().length, 0);
    const retry = rowOf("stale").querySelector("button");
    retry.focus();
    host.sidebar = null;
    retry.emit("click");
    await settle();
    assert.deepEqual(cards(), ["image:7"]);
    assert.equal(document.activeElement, imagesTab);
});

test("read again, a preview of an image that changed follows it to the image as it is now, and keeps the keyboard where it was", async () => {
    await restore([image, copy(8), copy(9)]);
    card(8).emit("click");
    await settle();
    assert.deepEqual([previewPane.hidden, previewPane.dataset.sidebarItem], [false, "image:8"]);
    assert.equal(document.activeElement, closeButton, "a preview opened on purpose starts with its close button");
    // The middle image was staged again: the list now has another copy in its place.
    host.images = [image, copy(8, 2), copy(9)];
    await sidebar.start(epoch);
    assert.deepEqual([previewPane.hidden, previewPane.dataset.sidebarItem, previewPane.dataset.sidebarRevision], [false, "image:8", "2"],
        "the preview stays on show, as the image it is now (0.31.8: an edit confirmed while it was on show)");
    assert.equal(document.activeElement, closeButton, "nothing moves the keyboard");
    assert.deepEqual(cards(), ["image:7", "image:8", "image:9"]);
    // Gone from the list, the preview goes and the keyboard follows to what took its card's place.
    host.images = [image, copy(9)];
    await sidebar.start(epoch);
    assert.equal(previewPane.hidden, true);
    assert.equal(focused(), "image:9", "the keyboard goes to the card now at its place");
    await restore();
});

test("taking an image out hands the keyboard to the card now at its place, or to the Images tab when none is left", async () => {
    await restore([image, copy(8), copy(9)]);
    card().focus();
    await rightClick(card());
    await choose("从暂存移除");
    assert.equal(panel.byId.get("dialog").open, true, "removal is confirmed first");
    host.images = [copy(8), copy(9)];
    await confirm();
    assert.deepEqual(acted().map(({action}) => action), ["remove"]);
    assert.deepEqual(cards(), ["image:8", "image:9"]);
    assert.equal(focused(), "image:8", "the card that took its place has the keyboard");

    // From the preview: its card takes the keyboard before the dialog, and that card's place after.
    card(9).emit("click");
    await settle();
    await rightClick(frame);
    await choose("从暂存移除");
    assert.equal(document.activeElement, card(9), "the preview made way, and its card has the keyboard");
    host.images = [copy(8)];
    await confirm();
    assert.equal(focused(), "image:8", "the last of the rest has the keyboard");

    card(8).emit("click");
    await settle();
    await rightClick(frame);
    await choose("从暂存移除");
    host.images = [];
    await confirm();
    assert.deepEqual([cards(), focused(), previewPane.hidden], [[], "sidebar-images", true],
        "with no card left, the Images tab has the keyboard");
    await restore();
});

test("a menu asked for from the keyboard leaves the keyboard where it was when dismissed; Escape then leaves the preview and the drawer one at a time", async () => {
    await restore([image, copy(8)]);
    // A preview opened on purpose: its close button has the keyboard.
    card().emit("click");
    await settle();
    assert.equal(document.activeElement, closeButton);
    const {first, filled} = await keyboardMenu(frame);
    // The menu opens under what was asked about, as a window the keyboard can work in.
    assert.deepEqual([first.rows[0].keyboard, first.anchor], [true, [previewPane.box.left, previewPane.box.bottom]]);
    assert.ok(filled.rows.every(row => row.separator || row.keyboard), "a menu asked for from the keyboard says so on every row");
    // Dismissed as the menu window dismisses it: the button the menu was asked from still has the keyboard.
    dismissMenu();
    await wait(300);
    assert.deepEqual([document.activeElement, previewPane.hidden, previewPane.dataset.sidebarItem], [closeButton, false, "image:7"]);
    // A choice from that menu acts on the image and leaves the keyboard on the button.
    await keyboardMenu(frame);
    click(latest, latest.rows.findIndex(row => row.label === "钉回桌面"));
    await settle();
    assert.deepEqual([acted().at(-1).action, document.activeElement], ["restore", closeButton]);

    // Escape leaves the preview, and the keyboard goes to its card; the next Escape is the panel's.
    assert.equal(sidebar.escape(), true);
    assert.deepEqual([previewPane.hidden, focused()], [true, "image:7"]);
    assert.equal(sidebar.escape(), false);

    // Too narrow for the sidebar beside the grid: it opens as a drawer, and Escape closes that first.
    globalThis.innerWidth = 300;
    sidebar.measure();
    assert.deepEqual([aside.hidden, toggle.hidden], [true, false]);
    toggle.emit("click");
    assert.equal(aside.hidden, false);
    card(8).focus();
    assert.equal(sidebar.escape(), true, "with the drawer open Escape closes the drawer, not the panel");
    assert.deepEqual([aside.hidden, focused()], [true, "sidebar-toggle"], "and the keyboard goes back to its toggle");
    assert.equal(sidebar.escape(), false);
    globalThis.innerWidth = 1280;
    sidebar.measure();
    await restore();
});
