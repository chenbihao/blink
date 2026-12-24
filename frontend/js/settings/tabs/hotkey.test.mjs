import {test} from "node:test";
import assert from "node:assert/strict";
import {setCurrentConfig} from "../shared/state.js";

test("全屏暂停开关兼容旧配置、保存后回填、失败回滚", async () => {
    const writes = [];
    let fail = false;
    globalThis.window = {__TAURI__: {core: {invoke: async (cmd, args) => {
        writes.push([cmd, args]);
        if (fail) throw new Error("save failed");
    }}}};
    const toggle = {
        checked: false,
        addEventListener(type, fn) { this[type] = fn; },
    };
    const status = {};
    const elements = {"pause-in-fullscreen": toggle, "hotkey-status": status};
    globalThis.document = {getElementById: id => elements[id] ?? null};
    const {initHotkeyTab, applyHotkeyConfig} = await import("./hotkey.js");
    const cfg = {hotkey: {modifiers: ["alt"], key: " ", display: "Alt+Space"}};
    setCurrentConfig(cfg);
    initHotkeyTab(cfg);
    assert.equal(toggle.checked, true);
    toggle.checked = false;
    const pending = toggle.change();
    assert.equal(toggle.disabled, true);
    applyHotkeyConfig(cfg);
    assert.equal(toggle.checked, false);
    await pending;
    assert.deepEqual(writes, [["set_config", {key: "pause_in_fullscreen", value: false}]]);
    assert.equal(cfg.hotkey.pause_in_fullscreen, false);
    fail = true;
    toggle.checked = true;
    await toggle.change();
    assert.equal(toggle.checked, false);
    assert.equal(toggle.disabled, false);
    assert.match(status.textContent, /save failed/);
    applyHotkeyConfig({hotkey: {...cfg.hotkey, pause_in_fullscreen: true}});
    assert.equal(toggle.checked, true);
});
