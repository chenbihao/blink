import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";
import {EVENTS} from "../shared/event-names.js";

test("the toolbar and context menu submit group edits for the active workspace", async () => {
    const {byId, grid} = installPanel();
    const layout = {
        revision: 1, columns: 12, rows: 6, locked: false,
        workspaces: [{id: 2, title: "Work", columns: 12, rows: 6}],
        groups: [
            {id: 1, workspace: 2, display_mode: "expanded", title: "a", rect: {x: 0, y: 0, w: 2, h: 2}},
            {id: 2, workspace: 2, display_mode: "compact", title: "", rect: {x: 3, y: 0, w: 1, h: 1}},
            {id: 3, workspace: 2, display_mode: "large", title: "c", rect: {x: 6, y: 0, w: 2, h: 2}},
        ],
        cards: [1, 2, 3].map(group => ({id: 10 + group, title: "b", span: {w: 1, h: 1},
            place: {kind: "grid", workspace: 2, group, x: 0, y: 0}})),
        bindings: {}, sync: {},
    };
    layout.groups.push({id: 4, workspace: 2, display_mode: "expanded", title: "", rect: {x: 9, y: 0, w: 1, h: 1}});
    for (let i = 1; i < 5; i++) {
        layout.cards.push({...layout.cards[2], id: 13 + i, place: {...layout.cards[2].place, x: i}});
    }
    for (const card of layout.cards) layout.bindings[card.id] = {kind: "web", url: "https://example.test/" + card.id};
    layout.bindings[16] = {kind: "application", path: "C:/Tools/Tool.lnk"};
    const opens = [];
    const listeners = new Map();
    const edits = [];
    let items;
    window.fetch = async () => ({ok: true, text: async () => ""});
    document.body.insertAdjacentHTML = () => {};
    window.ResizeObserver = class { observe() {} };
    window.matchMedia = () => ({addEventListener() {}});
    window.__TAURI__ = {
        event: {listen: async (key, cb) => { listeners.set(key, cb); }},
        core: {invoke: async (command, args) => {
            if (command === "quick_panel_snapshot") return {layout};
            if (command === "quick_panel_sidebar") return {images: [], notes: [], visible_images: []};
            if (command === "quick_panel_edit") {
                edits.push(args.edit);
                return {layout};
            }
            if (command === "quick_panel_open") opens.push(args.id);
            if (command === "quick_panel_set_sort_mode") return {folders: {[args.group]: args.mode}};
            if (command === "show_context_menu") items = JSON.parse(args.items);
            return {};
        }},
    };
    const {tr} = await import("./strings.js");
    await import("./main.js");
    await window.showQuickPanel(1);
    const settle = () => new Promise(resolve => setImmediate(resolve));
    const menu = async target => {
        items = null;
        document.fire("contextmenu", {target, type: "contextmenu", clientX: 260, clientY: 130});
        await settle();
        return items.map(row => row.separator ? "|" : row.label);
    };
    const choose = async (target, key, args) => {
        await menu(target);
        const actionId = items.findIndex(row => row.label === tr(key, args));
        assert.ok(actionId >= 0, key);
        listeners.get(EVENTS.CONTEXT_MENU_ACTION)({payload: {...items[actionId], actionId}});
        await settle();
    };
    // Exercise the actual event handlers and IPC payloads with a fixed backend snapshot.
    byId.get("group").emit("click");
    await settle();
    await choose(grid, "newGroup");
    const heading = id => grid.querySelector('.qp-group-heading[data-object="' + id + '"]');
    const compact = () => grid.querySelector(".qp-group-thumbnails");
    const preview = () => grid.querySelector(".qp-group-all");
    const fourth = () => grid.querySelector('[data-object="16"]');
    assert.deepEqual(await menu(heading(1)), [
        "添加快捷方式…", "重命名", "|", "中文件夹（2×2）", "小文件夹（1×1）", "调整大小…", "|", "指定位置…", "|", "解散分组",
    ]);
    assert.equal(items.at(-1).danger, false);
    assert.deepEqual(await menu(heading(4).closest(".qp-group").querySelector(".qp-group-body")),
        ["添加快捷方式…", "重命名", "|", "调整大小…", "|", "指定位置…", "|", "解散分组"]);
    assert.deepEqual(await menu(compact()), [
        "添加快捷方式…", "重命名", "|", "展开分组（1×1）", "中文件夹（2×2）", "按使用频次排序", "|", "指定位置…", "|", "解散分组",
    ]);
    assert.deepEqual(await menu(fourth()), [
        "打开", "打开所在位置", "打开目标所在位置", "|", "重新定位", "复制快捷方式路径", "复制目标路径", "|",
        "重命名", "移到首位", "移到末尾", "移动到", "|", "移除快捷方式",
    ]);
    assert.equal(items.at(-1).danger, true);
    const {setLang} = await import("../i18n/index.js");
    setLang("en");
    layout.workspaces.push({id: 9, title: "Home", columns: 12, rows: 6});
    assert.deepEqual(await menu(preview()), [
        "Add shortcut…", "Rename", "|", "Expand group (3×2)", "Small folder (1×1)", "Sort by use",
        "|", "Set position…", "Move to another workspace…", "|", "Dissolve group",
    ]);
    await choose(heading(3), "sortByUse");
    assert.ok((await menu(heading(3))).includes("Sort by hand"));
    assert.ok(!(await menu(fourth())).includes("Dissolve group"));
    await choose(heading(3), "sortManual");
    await choose(fourth(), "moveToFront");
    await choose(heading(1), "makeLarge");
    await choose(heading(1), "makeCompact");
    await choose(compact(), "expandFolder", {shape: "1×1"});
    await choose(heading(3), "makeCompact");
    await choose(heading(1), "moveWorkspace");
    await choose(heading(1), "dissolve");
    setLang("zh");
    assert.deepEqual(edits, [
        {kind: "create_group", workspace: 2, title: "", rect: {x: 4, y: 0, w: 2, h: 2}},
        {kind: "create_group", workspace: 2, title: "", rect: {x: 4, y: 2, w: 2, h: 2}},
        {kind: "move", id: 16, place: {kind: "grid", workspace: 2, group: 3, x: 0, y: 0}},
        {kind: "set_group_mode", id: 1, mode: "large", rect: {x: 0, y: 0, w: 2, h: 2}},
        {kind: "fold_group", id: 1},
        {kind: "expand_group", id: 2, rect: {x: 3, y: 0, w: 1, h: 1}},
        {kind: "set_group_mode", id: 3, mode: "compact", rect: {x: 6, y: 0, w: 1, h: 1}},
        {kind: "move_group_workspace", id: 1, workspace: 9, rect: null},
        {kind: "dissolve", id: 1},
    ]);
    const input = byId.get("inline-input");
    const popover = byId.get("popover");
    const before = edits.length;
    fourth().emit("click", {detail: 1});
    assert.deepEqual(opens, [16]);
    preview().emit("click", {detail: 1});
    assert.deepEqual(popover.querySelectorAll(".qp-card").map(node => node.dataset.object), ["13", "14", "15", "16", "17"]);
    popover.hidePopover();
    for (const id of [2, 3]) {
        heading(id).focus();
        heading(id).emit("click", {detail: 1});
        assert.ok(!popover.matches(":popover-open"));
        heading(id).emit("dblclick");
        assert.ok(input.matches(":popover-open"));
        assert.equal(input.value, id === 2 ? "" : "c");
        input.emit("keydown", {key: "Escape"});
        heading(id).emit("keydown", {key: "F2"});
        assert.ok(input.matches(":popover-open"));
        input.emit("keydown", {key: "Escape"});
        heading(id).emit("click", {detail: 0});
        assert.equal(popover.dataset.kind, "folder");
        popover.hidePopover();
        assert.equal(document.activeElement, heading(id));
        // Dismissing with the pointer suppresses its trailing click, never the next Enter.
        document.fire("pointerdown", {button: 0, target: heading(id)});
        heading(id).emit("click", {detail: 0});
        popover.hidePopover();
        heading(id).emit("click", {detail: 0});
        assert.equal(popover.dataset.kind, "folder");
        popover.hidePopover();
    }
    layout.locked = true;
    await window.showQuickPanel(2);
    heading(2).emit("dblclick");
    assert.ok(!input.matches(":popover-open"));
    compact().emit("click", {detail: 1});
    assert.equal(popover.dataset.kind, "folder");
    popover.hidePopover();
    fourth().emit("click", {detail: 1});
    assert.deepEqual(opens, [16, 16]);
    assert.equal(edits.length, before);
    window.hideQuickPanel();
});
