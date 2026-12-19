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
            if (command === "show_context_menu") items = JSON.parse(args.items);
            return {};
        }},
    };
    const {tr} = await import("./strings.js");
    await import("./main.js");
    await window.showQuickPanel(1);
    const settle = () => new Promise(resolve => setImmediate(resolve));
    const choose = async (target, key) => {
        items = null;
        document.fire("contextmenu", {target, type: "contextmenu", clientX: 260, clientY: 130});
        await settle();
        const actionId = items.findIndex(row => row.label === tr(key));
        assert.ok(actionId >= 0, key);
        listeners.get(EVENTS.CONTEXT_MENU_ACTION)({payload: {...items[actionId], actionId}});
        await settle();
    };
    // Exercise the actual event handlers and IPC payloads with a fixed backend snapshot.
    byId.get("group").emit("click");
    await settle();
    await choose(grid, "newGroup");
    await choose(grid.querySelector(".qp-group-heading"), "foldFolder");
    await choose(grid.querySelector(".qp-folder-tile"), "expandFolder");
    await choose(grid.querySelector(".qp-group-heading"), "dissolve");
    assert.deepEqual(edits, [
        {kind: "create_group", workspace: 2, title: "", rect: {x: 4, y: 0, w: 2, h: 2}},
        {kind: "create_group", workspace: 2, title: "", rect: {x: 4, y: 2, w: 2, h: 2}},
        {kind: "fold_group", id: 1},
        {kind: "expand_group", id: 2, rect: {x: 3, y: 0, w: 1, h: 1}},
        {kind: "dissolve", id: 1},
    ]);
    // Only a double-click on the label enters rename, including an empty label.
    const input = byId.get("inline-input");
    document.fire("dblclick", {target: grid.querySelector(".qp-folder-tile")});
    assert.ok(!input.matches(":popover-open"));
    document.fire("dblclick", {target: grid.querySelector(".qp-folder-label")});
    assert.ok(input.matches(":popover-open"));
    assert.equal(input.value, "");
    input.emit("keydown", {key: "Escape"});
    assert.equal(edits.length, 5);
    const name = grid.querySelector(".qp-folder-name");
    name.emit("click", {detail: 1});
    assert.ok(!byId.get("popover").matches(":popover-open"));
    name.emit("click", {detail: 0});
    assert.equal(byId.get("popover").dataset.kind, "folder");
    window.hideQuickPanel();
});
