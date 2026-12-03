import assert from "node:assert/strict";
import test from "node:test";
import {setImmediate} from "node:timers/promises";

test("panel sync opt-in, incoming URL review and conflict confirmation", async () => {
    const calls = [];
    const controls = new Map();
    const radios = new Map();
    const host = {
        contains() { return false; },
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
        querySelector(value) { return radios.get(value); },
    };
    const empty = {cards: {}, groups: {}, dock: []};
    const target = {kind: "web", url: "https://example.test/<check>"};
    const card = {title: "<img src=x>", target, span: {w: 1, h: 1}, place: {kind: "dock"}};
    const remote = {...empty, cards: {remote: card}, dock: ["remote"]};
    // A folder holds a list, and its shape conflict carries the mode since format 2.
    const filed = {...empty, groups: {3: {title: "Tools", rect: {x: 0, y: 0, w: 2, h: 2}, display_mode: "large"}},
        cards: {7: {title: "Notes", target, span: {w: 1, h: 1}, place: {kind: "grid", group: 3, x: 0, y: 0}}}};
    const conflicts = [
        {key: "place:remote", field: "place", title: card.title,
            local: {kind: "dock"}, remote: {kind: "grid", x: 0, y: 0}},
        {key: "shape:folder", field: "group_rect", title: "Tools",
            local: {display_mode: "large", rect: {x: 0, y: 0, w: 2, h: 2}}, remote: {x: 1, y: 0, w: 2, h: 2}},
    ];
    let initial = true;
    let geometryBlocked = false;
    globalThis.document = {getElementById: () => host, activeElement: {}};
    globalThis.window = {__TAURI__: {core: {async invoke(command, {request}) {
        assert.equal(command, "quick_panel_sync");
        calls.push(request);
        switch (request.kind) {
            case "status": return {enabled: false};
            case "set_enabled": return {enabled: request.enabled};
            case "preview":
                if (geometryBlocked) {
                    return {first: false, token: "blocked", local: remote, remote, remote_revision: 2,
                        conflicts: [{key: "geometry:layout", field: "geometry", local: false, remote: false}]};
                }
                return initial
                    ? {first: true, token: "first", conflicts: [], local: empty, remote, remote_revision: 1}
                    : {first: false, token: "conflict", local: {...remote, ...filed}, remote, remote_revision: 2,
                        conflicts};
            case "resolve":
                return {first: initial, direction: request.direction, token: "resolved",
                    conflicts: [], local: empty, remote, result: remote};
            case "commit": return {revision: 2};
            default: throw new Error(request.kind);
        }
    }}}};
    try {
        const {initQuickPanelSync} = await import("./quick-panel-sync.js");
        initQuickPanelSync();
        await setImmediate();
        assert.equal(controls.has("preview"), false);
        controls.get("enabled").checked = true;
        controls.get("enabled").run();
        await setImmediate();

        controls.get("preview").run();
        await setImmediate();
        assert.equal(controls.has("commit"), false);
        assert.match(host.markup, /https:\/\/example\.test\/&lt;check&gt;/);
        assert.doesNotMatch(host.markup, /<img src=x>/);
        controls.get("use_remote").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "resolve", token: "first", direction: "remote"});
        controls.get("commit").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "commit", token: "resolved"});

        initial = false;
        controls.get("preview").run();
        await setImmediate();
        assert.equal(controls.has("commit"), false);
        // The folder's members are listed by their place in it, and a side's shape by its mode.
        assert.match(host.markup, /Tools <span>[^<]*· 2×2 · 大文件夹<\/span>/);
        assert.match(host.markup, /Notes <span>Tools · 列表第 1 项 · 1×1/);
        assert.match(host.markup, /采用远端\s*<span>[^<]*· 2×2<\/span>/);
        radios.set('[name="panel-sync-choice-0"]:checked', {value: "local"});
        radios.set('[name="panel-sync-choice-1"]:checked', {value: "remote"});
        controls.get("resolve").run();
        await setImmediate();
        assert.deepEqual(calls.at(-1), {kind: "resolve", token: "conflict",
            choices: {"place:remote": "local", "shape:folder": "remote"}});
        assert.equal(controls.has("commit"), true);

        geometryBlocked = true;
        controls.get("preview").run();
        await setImmediate();
        assert.equal(controls.has("resolve"), false);
        assert.equal(controls.has("commit"), false);
        assert.match(host.markup, /role="status"/);
        assert.equal((host.markup.match(/value="(?:local|remote)"\s+disabled/g) ?? []).length, 2);
    } finally {
        delete globalThis.window;
        delete globalThis.document;
    }
});
