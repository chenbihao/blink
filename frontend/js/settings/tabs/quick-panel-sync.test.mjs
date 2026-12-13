import assert from "node:assert/strict";
import test from "node:test";
import {setImmediate} from "node:timers/promises";

test("panel sync opt-in, summary-first preview, conflict cards and the match offer", async () => {
    const calls = [];
    const controls = new Map();
    const radios = new Map();
    const host = {
        markup: "",
        contains() { return false; },
        getClientRects() { return [1]; },
        set innerHTML(value) {
            this.markup = value;
            controls.clear();
            for (const match of value.matchAll(/<(input|button)\b[^>]*data-panel-sync="([^"]+)"/g)) {
                const [, tag, kind] = match;
                controls.set(kind, {
                    tagName: tag.toUpperCase(), dataset: {panelSync: kind},
                    addEventListener(_event, run) { this.run = run; },
                });
            }
        },
        querySelectorAll() { return [...controls.values()]; },
        querySelector(value) {
            if (value.includes(":checked")) return radios.get(value);
            if (value.startsWith("[name=")) return {focus() {}};
            return controls.get(value.match(/data-panel-sync="([^"]+)"/)?.[1]);
        },
    };
    const empty = {cards: {}, groups: {}, dock: []};
    const doc = {kind: "file"};
    const web = {kind: "web", url: "https://example.test/<check>"};
    const span = {w: 1, h: 1};
    const cell = (x, y) => ({kind: "grid", x, y});
    const local = {...empty, cards: {
        keep: {title: "Keep", target: doc, span, place: cell(0, 0)},
        gone: {title: "Gone", target: doc, span, place: cell(1, 0)},
        mine: {title: "Mine", target: doc, span, place: cell(2, 0)},
    }};
    const remote = {...empty, cards: {
        remote: {title: "<img src=x>", target: web, span, place: {kind: "dock"}},
    }, dock: ["remote"]};
    const result = {...remote, cards: {
        ...remote.cards, keep: local.cards.keep, mine: {...local.cards.mine, title: "Renamed"},
    }};
    const conflicts = [
        {key: "place:remote", field: "place", title: "<img src=x>",
            local: {kind: "dock"}, remote: {kind: "grid", x: 0, y: 0}},
        {key: "shape:folder", field: "group_rect", title: "Tools",
            local: {display_mode: "large", rect: {x: 0, y: 0, w: 2, h: 2}}, remote: {x: 1, y: 0, w: 2, h: 2}},
    ];
    let stage = "off";
    globalThis.document = {getElementById: () => host, activeElement: {}};
    globalThis.window = {__TAURI__: {core: {async invoke(command, args) {
        if (command === "quick_panel_match") {
            calls.push({kind: "match"});
            return false;
        }
        const request = args.request;
        assert.equal(command, "quick_panel_sync");
        calls.push(request);
        switch (request.kind) {
            case "status": return {enabled: stage !== "off", revision: null};
            case "set_enabled": return {enabled: request.enabled};
            case "preview":
                if (stage === "blocked") {
                    // A merge that fits on neither side has no layout to apply yet.
                    return {first: false, token: "blocked", local, remote, remote_revision: 2, result: null,
                        conflicts: [{key: "geometry:layout", field: "geometry", local: false, remote: false}]};
                }
                return stage === "first"
                    ? {first: true, token: "first", conflicts: [], local: empty, remote, remote_revision: 1, result: null}
                    : {first: false, token: "conflict", local, remote, remote_revision: 2, result, conflicts};
            case "resolve":
                return {first: stage === "first", direction: request.direction, token: "resolved",
                    conflicts: [], local: empty, remote, result: remote};
            case "commit": return {revision: 2, unbound: 3};
            default: throw new Error(request.kind);
        }
    }}}};
    try {
        const {diffLayouts, initQuickPanelSync} = await import("./quick-panel-sync.js");
        initQuickPanelSync();
        await setImmediate();
        // Off: the switch, and nothing to do until it is turned on.
        assert.equal(controls.has("preview"), false);
        assert.match(host.markup, /未启用/);
        assert.doesNotMatch(host.markup, /上次同步到版本/);
        // The switch is the one the settings page uses elsewhere, not a bare checkbox,
        // and its name is what is read out for it.
        assert.match(host.markup, /<label class="sync-toggle">\s*<span>[^<]+<\/span>\s*<span class="switch">\s*<input type="checkbox" data-panel-sync="enabled"/);

        stage = "first";
        controls.get("enabled").checked = true;
        controls.get("enabled").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "set_enabled", enabled: true});
        assert.equal(controls.has("preview"), true);
        assert.match(host.markup, /尚未同步/);

        controls.get("preview").run();
        await setImmediate();
        assert.equal(controls.has("commit"), false);
        assert.equal(controls.has("use_remote"), true);
        controls.get("use_remote").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "resolve", token: "first", direction: "remote"});
        controls.get("commit").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "commit", token: "resolved"});
        // The result says what the sync left for this device to find, and offers to go and do it.
        assert.match(host.markup, /工作台布局已同步到版本 2。/);
        assert.match(host.markup, /打开工作台智能匹配（3）/);
        assert.match(host.markup, /上次同步到版本 r2/);
        assert.match(host.markup, /已同步 r2/);
        assert.equal(controls.has("preview"), true);
        controls.get("match").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "match"});
        assert.match(host.markup, /没有需要在本机定位的卡片。/);
        assert.equal(controls.has("match"), false);

        stage = "conflict";
        controls.get("preview").run();
        await setImmediate();
        assert.equal(controls.has("commit"), true);
        // What would change comes before anything else; the listing is folded away.
        const pills = host.markup.match(/<div class="sync-pills"[^>]*>(.*?)<\/div>/)?.[1] ?? "";
        assert.deepEqual([...pills.matchAll(/>([^<]+)<\/span>/g)].map(match => match[1]),
            ["+1 新增", "~1 变更", "-1 移除", "!1 待审核", "1 处分组或工作区变更"]);
        assert.match(host.markup, /<details class="sync-details">\s*<summary>完整明细<\/summary>/);
        assert.doesNotMatch(host.markup, /<details[^>]*\sopen/);
        // Names and addresses from the server are shown as text, never as markup.
        assert.match(host.markup, /https:\/\/example\.test\/&lt;check&gt;/);
        assert.doesNotMatch(host.markup, /<img src=x>/);
        // Each conflict is a pair of cards to click, each saying where its side's item would be.
        assert.match(host.markup, /&lt;img src=x&gt;<\/span>\s*<span class="sync-conflict-kind">摆位冲突<\/span>/);
        assert.match(host.markup, /采用远端\s*<\/span>\s*<span class="sync-conflict-value">第 1 列，第 1 行<\/span>/);
        assert.match(host.markup, /Tools<\/span>\s*<span class="sync-conflict-kind">分组位置、大小或形态冲突<\/span>/);
        assert.match(host.markup, /采用远端\s*<\/span>\s*<span class="sync-conflict-value">第 2 列，第 1 行 · 2×2<\/span>/);
        assert.match(host.markup, /采用本机\s*<\/span>\s*<span class="sync-conflict-value">第 1 列，第 1 行 · 2×2 · 大文件夹<\/span>/);
        radios.set('[name="panel-sync-choice-0"]:checked', {value: "local"});
        radios.set('[name="panel-sync-choice-1"]:checked', {value: "remote"});
        controls.get("resolve").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "resolve", token: "conflict",
            choices: {"place:remote": "local", "shape:folder": "remote"}});

        // A merge that fits on neither side is for the layout to settle, not a side to be taken.
        stage = "blocked";
        controls.get("preview").run();
        await setImmediate();
        assert.equal(controls.has("resolve"), false);
        assert.equal(controls.has("commit"), false);
        assert.match(host.markup, /role="status"/);
        assert.equal((host.markup.match(/value="(?:local|remote)"\s+disabled/g) ?? []).length, 2);
        assert.equal(controls.has("close"), true);

        // The diff reads the cards of every workspace, and counts what differs besides cards.
        const workspace = {cards: {}, groups: {}, dock: [], workspaces: {order: ["w2", "w1"], items: {
            w1: {title: "A", groups: {}, cards: {}},
            w2: {title: "B", groups: {}, cards: {c: {title: "C", target: doc, span, place: cell(0, 0)}}},
        }}};
        assert.deepEqual(diffLayouts(workspace, workspace),
            {added: 0, changed: 0, removed: 0, review: 0, other: 0});
        const renamed = structuredClone(workspace);
        renamed.workspaces.items.w2.cards.c.title = "D";
        renamed.workspaces.items.w1.title = "Z";
        renamed.workspaces.order.reverse();
        assert.deepEqual(diffLayouts(workspace, renamed),
            {added: 0, changed: 1, removed: 0, review: 0, other: 2});
        assert.deepEqual(diffLayouts(workspace, empty),
            {added: 0, changed: 0, removed: 1, review: 0, other: 2});
    } finally {
        delete globalThis.window;
        delete globalThis.document;
    }
});
