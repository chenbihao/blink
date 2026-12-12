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
add("sidebar-images", "button", tabs);
add("sidebar-notes", "button", tabs);
add("sidebar-scroll", "div", aside);
add("sidebar-toggle", "button");
const previewPane = add("image-preview", "section");
const header = add("", "header", previewPane);
add("preview-image-title", "strong", header);
add("preview-image-close", "button", header);
const frame = add("preview-image-frame", "div", previewPane);
frame.scrollTo = () => {};
add("preview-image-actions", "footer", previewPane);

const image = {id: 7, version: 3, width: 640, height: 480, saved_at: 1764573600000};
// The menu wire, as the Rust catalog serializes it: `panel` is what the Quick Panel is answered.
const fixture = JSON.parse(readFileSync(new URL("../shared/fixtures/content-actions-image.json", import.meta.url), "utf8"));
const source = {kind: "panel_image", id: 7, version: 3};
const calls = [];
const listeners = new Map();
let epoch = 1;
// What the host answers, until a test changes it.
const host = {visible: [], actions: fixture.panel.zh, outcome: {kind: "done", message: "已保存到剪贴板"}, failure: null};
globalThis.__TAURI__ = {
    core: {async invoke(command, args) {
        calls.push({command, args});
        switch (command) {
            case "quick_panel_sidebar":
                return {tab: "images", images: [image], visible_images: host.visible, notes: [], revision: 1, blocked: false};
            case "content_actions":
                if (typeof host.actions === "function") throw host.actions();
                return host.actions;
            case "run_content_action":
                if (host.failure) throw host.failure;
                return host.outcome;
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

const sidebar = createSidebar({epoch: () => epoch});
// The entry module routes a right-click to the sidebar by the item it landed on.
const route = (id, event) => sidebar.menuItems(event.target.closest("[data-sidebar-item]")?.dataset.sidebarItem,
    {preview: !!event.target.closest("#image-preview")});
await attachMenu({state: () => ({epoch, layout: {revision: 1}}), itemsFor: route,
    isCurrent: value => value === epoch, allowed: () => epoch !== 0, onClose: sidebar.unlockPreview});
await sidebar.start(epoch);

const status = panel.byId.get("status");
const statusActions = panel.byId.get("status-actions");
const card = () => panel.byId.get("sidebar-scroll").querySelector('[data-sidebar-item="image:7"]');
const shown = () => calls.filter(call => call.command === "show_context_menu")
    .map(({args}) => ({...args, rows: JSON.parse(args.items)}));
const ran = () => calls.filter(call => call.command === "run_content_action").map(call => call.args);
const labels = rows => rows.map(row => row.separator ? null : row.label);
const settled = rows => rows.filter(row => !row.separator).length * 31 + rows.filter(row => row.separator).length * 9 + 14;
// A macrotask: every promise the menu chained up to now has settled.
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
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
const click = (showing, actionId) => listeners.get(EVENTS.CONTEXT_MENU_ACTION)({payload: {
    menuId: showing.rows[0].menuId, generation: showing.rows[0].generation, actionId}});
/** Choose the row labelled `label` in the menu it last settled on. */
async function choose(label) {
    const row = latest.rows.findIndex(item => item.label === label);
    assert.ok(row !== -1, `the menu offers "${label}"`);
    click(latest, row);
    await settle();
}
/** The notice at the foot of the panel: its text, whether it is a failure, and the buttons it offers. */
const notice = () => ({text: status.textContent, error: panel.byId.get("feedback").hasAttribute("data-error"),
    actions: statusActions.children.map(button => button.getAttribute("aria-label"))});

test("a stashed image's menu is the panel's own items, the catalog's rows with their icons, then the one that removes it", async () => {
    const {first, filled} = await rightClick(card());
    // The menu opens at once; only the content section waits for the catalog.
    assert.deepEqual(labels(first.rows), ["预览", "在桌面显示", null, "正在加载操作…", null, "从暂存移除"]);
    assert.equal(first.rows[3].disabled, true, "the placeholder cannot be chosen");
    assert.equal(first.height, settled(first.rows), "the window is sized for its rows and lines");

    assert.deepEqual(filled.rows.filter(row => !row.separator).map(row => [row.label, row.icon]), [
        ["预览", "eye"], ["在桌面显示", "pin"],
        ...fixture.panel.zh.map(({title, icon}) => [title, icon]),
        ["从暂存移除", "trash-2"],
    ]);
    assert.deepEqual(filled.rows.map(row => !!row.separator),
        [false, false, true, false, true, false, true, false, true, false, false, true, false],
        "sections are told apart by a line; none leads, trails or doubles");
    assert.equal(filled.rows.at(-1).danger, true);
    assert.equal(filled.height, settled(filled.rows));
    assert.equal(filled.rows[0].menuId, first.rows[0].menuId, "the catalog fills the menu that opened");
    assert.ok(filled.rows[0].generation > first.rows[0].generation, "a click meant for the placeholder is a click on an old generation");
    assert.deepEqual([filled.rows[0].keyboard, filled.panelEpoch], [false, 1]);
});

test("the catalog is the backend's to write: in English the content rows follow it", async () => {
    setLang("en");
    try {
        host.actions = fixture.panel.en;
        const {first, filled} = await rightClick(card());
        assert.deepEqual(labels(first.rows), ["Preview", "Show on desktop", null, "Loading actions…", null, "Remove stashed copy"]);
        assert.deepEqual(labels(filled.rows), ["Preview", "Show on desktop", null, "Edit Image", null, "Recognize Text", null,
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
        assert.equal(labels(filled.rows)[1], "聚焦桌面钉图");
    } finally {
        host.visible = [];
        await sidebar.start(epoch);
    }
});

test("from inside the preview the same content actions are offered, and no way to preview what is on show", async () => {
    // A hover shows the preview without locking it on screen; a click would.
    card().emit("pointerenter");
    await new Promise(resolve => setTimeout(resolve, 240));
    assert.deepEqual([previewPane.dataset.sidebarItem, previewPane.dataset.sidebarRevision], ["image:7", "3"],
        "the preview carries the identity of the image it shows");

    const {filled} = await rightClick(frame);
    // The menu window takes the pointer off the preview: the image stays on show while the menu is about it.
    previewPane.emit("pointerleave");
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal(previewPane.hidden, false, "the preview outlives the hover that showed it");
    assert.equal(previewPane.dataset.sidebarItem, "image:7");
    assert.deepEqual(labels(filled.rows), ["在桌面显示", null, "编辑图片", null, "识别文字", null, "问 AI", null,
        "保存到剪贴板", "另存为…", null, "从暂存移除"]);
    await choose("识别文字");
    assert.deepEqual(ran(), [{source, actionId: "image.ocr"}], "the action names the image by id and version, never by bytes");

    // With the menu done the preview is back to hover closing: it closes by itself.
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal(previewPane.hidden, true, "the preview closes once the menu is done and the pointer is away");
    assert.equal(previewPane.dataset.sidebarItem, undefined);
});

test("a menu dismissed while the pointer is away closes the preview like a hover, and hovering works again", async () => {
    card().emit("pointerenter");
    await new Promise(resolve => setTimeout(resolve, 240));
    await rightClick(frame);
    previewPane.emit("pointerleave");
    listeners.get(EVENTS.CONTEXT_MENU_CLOSED)({payload: {menuId: latest.rows[0].menuId}});
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal(previewPane.hidden, true, "dismissed, the menu no longer holds the preview on show");
    assert.equal(previewPane.dataset.sidebarItem, undefined);

    card().emit("pointerenter");
    await new Promise(resolve => setTimeout(resolve, 240));
    assert.equal(previewPane.hidden, false, "hovering opens previews again after a menu was dismissed");
    assert.equal(previewPane.dataset.sidebarItem, "image:7");
    previewPane.emit("pointerleave");
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal(previewPane.hidden, true, "the reopened preview closes like a hover too");
});

test("a preview opened by click keeps its lock after the menu on it ends", async () => {
    card().emit("click");
    await new Promise(resolve => setTimeout(resolve, 240));
    assert.equal(previewPane.hidden, false, "a click locks the preview on show");
    await rightClick(frame);
    previewPane.emit("pointerleave");
    await choose("识别文字");
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal(previewPane.hidden, false, "a locked preview outlives the menu that was opened on it");
    assert.equal(previewPane.dataset.sidebarItem, "image:7");
    // The close button is still the way out of a preview the user opened by click.
    panel.byId.get("preview-image-close").emit("click");
    assert.equal(previewPane.hidden, true);
    assert.equal(previewPane.dataset.sidebarItem, undefined);
});

test("recognized text goes to the clipboard whole, and the notice shows one line of it with a way into the editor", async () => {
    const editSource = {kind: "capability_result", capabilityId: "ocr_image"};
    host.outcome = {kind: "text", text: "  第一行\n\n第二行  ", message: "已识别文字并复制", edit_source: editSource};
    await rightClick(card());
    await choose("识别文字");
    assert.deepEqual(calls.find(call => call.command === "copy_to_clipboard").args, {text: "  第一行\n\n第二行  "});
    assert.deepEqual(notice(), {text: "已识别文字并复制：第一行 第二行", error: false, actions: ["编辑"]});
    statusActions.children[0].emit("click");
    await settle();
    assert.deepEqual(calls.find(call => call.command === "open_content_editor").args,
        {request: {body: "  第一行\n\n第二行  ", source: editSource}}, "the editor is told where the text came from");
});

test("a long recognition is cut to one line; a hint is kept; nothing recognized is said plainly and copies nothing", async () => {
    host.outcome = {kind: "text", text: "一".repeat(60), hint: "置信度 92%", message: "已识别文字并复制",
        edit_source: {kind: "capability_result", capabilityId: "ocr_image"}};
    await rightClick(card());
    await choose("识别文字");
    assert.equal(notice().text, "已识别文字并复制（置信度 92%）：" + "一".repeat(40) + "…");

    host.outcome = {kind: "text", text: "  \n ", message: "没有识别到文字", edit_source: {kind: "capability_result", capabilityId: "ocr_image"}};
    await rightClick(card());
    calls.length = 0;
    await choose("识别文字");
    assert.ok(!calls.some(call => call.command === "copy_to_clipboard"), "there is nothing to copy");
    assert.deepEqual(notice(), {text: "没有识别到文字", error: false, actions: []});
});

test("in English the notice takes its punctuation from the interface language", async () => {
    setLang("en");
    host.actions = fixture.panel.en;
    try {
        host.outcome = {kind: "text", text: "hello", hint: "Windows OCR", message: "Recognized Text and copied",
            edit_source: {kind: "capability_result", capabilityId: "ocr_image"}};
        await rightClick(card());
        await choose("Recognize Text");
        assert.equal(notice().text, "Recognized Text and copied (Windows OCR): hello");

        host.outcome = {kind: "text", text: "hello", message: "Transcription copied"};
        await rightClick(card());
        await choose("Save to Clipboard");
        assert.equal(notice().text, "Transcription copied: hello");
    } finally {
        setLang("zh");
        host.actions = fixture.panel.zh;
        host.outcome = {kind: "done", message: "已保存到剪贴板"};
    }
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
        [["预览", false], ["在桌面显示", false], ["操作加载失败", true], ["从暂存移除", false]]);

    host.actions = [];
    ({filled} = await rightClick(card()));
    assert.deepEqual(labels(filled.rows), ["预览", "在桌面显示", null, "从暂存移除"]);
    host.actions = fixture.panel.zh;
});

test("a click from before the catalog arrived runs nothing, and neither does one for an image that has changed", async () => {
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

    card().dataset.sidebarRevision = "3";
    const {filled: again} = await rightClick(card());
    calls.length = 0;
    click(again, 3);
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
