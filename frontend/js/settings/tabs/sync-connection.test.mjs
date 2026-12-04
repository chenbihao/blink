import {test} from "node:test";
import assert from "node:assert/strict";

const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const element = (dataset = {}) => ({
    dataset, value: "", disabled: false, readOnly: false, textContent: "", handlers: {}, attributes: new Set(),
    classList: {add() {}, remove() {}, toggle() {}},
    addEventListener(name, handler) { this.handlers[name] = handler; },
    hasAttribute(name) { return this.attributes.has(name); },
    focus() {},
});
let fields, buttons, statuses, markup;
const decode = value => value.replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
const container = {
    get innerHTML() { return markup; },
    set innerHTML(html) {
        markup = html;
        fields = new Map([...html.matchAll(/<input[^>]+data-key="([^"]+)"[^>]*>/g)].map(([tag, key]) => {
            const input = element({key});
            input.value = decode(tag.match(/value="([^"]*)"/)?.[1] || "");
            return [key, input];
        }));
        buttons = new Map([...html.matchAll(/<button[^>]+data-action="([^"]+)"[^>]*>/g)].map(([tag, action]) => {
            const button = element({action});
            if (tag.includes("disabled")) { button.disabled = true; button.attributes.add("disabled"); }
            return [action, button];
        }));
        statuses = new Map(["sync-conn-status", "sync-run-status"].map(id => [id, element()]));
    },
    querySelector(selector) {
        if (selector.startsWith("#")) return statuses.get(selector.slice(1));
        const key = selector.match(/data-key="([^"]+)"/)?.[1];
        if (key) return fields.get(key);
        return buttons.get(selector.match(/data-action="([^"]+)"/)?.[1]);
    },
    querySelectorAll(selector) { return [...(selector === ".plugin-field" ? fields : buttons).values()]; },
};
globalThis.window = globalThis;
globalThis.document = {getElementById: id => id === "sync-container" ? container : null, querySelectorAll: () => []};
let saved = {url: "", username: "", has_password: false};
const calls = [];
let saveError = false, testError = false, finishTest;
window.__TAURI__ = {core: {invoke: async (cmd, args) => {
    calls.push({cmd, args});
    if (cmd === "get_sync_settings") return {...saved};
    if (cmd === "save_sync_settings") {
        if (saveError) throw new Error("保存失败");
        saved = {url: args.url, username: args.username, has_password: Boolean(args.password) || saved.has_password};
        return {...saved};
    }
    if (cmd === "test_sync_connection") {
        if (testError) throw new Error("连接失败");
        return new Promise(resolve => { finishTest = () => resolve({status: "empty_server"}); });
    }
    if (cmd === "run_sync") throw new Error("同步失败");
    throw new Error(cmd);
}}};
const {connectionSummary, initSyncTab} = await import("./sync.js");
const {applyI18n} = await import("../../i18n/index.js");
initSyncTab(); await tick();
const fill = (key, value) => { const input = fields.get(key); input.value = value; input.handlers.input(); };
const click = action => buttons.get(action).handlers.click();
const formOpen = () => fields.size > 0;
/** Leave the connection form as asked: expanded, or folded to its summary. */
async function showForm(open) {
    if (formOpen() !== open && buttons.has("toggle-conn")) await click("toggle-conn");
    assert.equal(formOpen(), open);
}

test("未配置时表单展开；「保存并测试」用当前表单，失败保留草稿，重复点击不会重入", async () => {
    // Nothing saved yet: the form is there, with one primary way out of it and
    // no summary actions.
    assert.equal(formOpen(), true);
    assert.equal(buttons.has("test-conn"), true);
    for (const action of ["save-conn", "clear-password", "test-saved", "toggle-conn"]) {
        assert.equal(buttons.has(action), false, action);
    }
    fill("sync_url", "https://dav.example.com/private/dav"); fill("sync_username", "user"); fill("sync_password", " secret ");
    saveError = true;
    await click("test-conn");
    assert.equal(calls.filter(c => c.cmd === "test_sync_connection").length, 0);
    assert.equal(fields.get("sync_password").value, " secret ");
    assert.match(statuses.get("sync-conn-status").textContent, /保存失败/);
    saveError = false; testError = true;
    await click("test-conn");
    assert.deepEqual(calls.slice(-2).map(c => c.cmd), ["save_sync_settings", "test_sync_connection"]);
    assert.equal(fields.get("sync_password").value, " secret ");
    assert.match(statuses.get("sync-conn-status").textContent, /连接失败/);
    // The connection is saved but not verified: a redraw (here for a language
    // change) keeps the form up and what was typed in it.
    applyI18n("en");
    assert.equal(formOpen(), true);
    assert.equal(fields.get("sync_password").value, " secret ", "重绘保留密码草稿");
    assert.equal(fields.get("sync_url").value, "https://dav.example.com/private/dav");
    assert.equal(buttons.has("save-conn"), true, "a saved connection can be saved again on its own");
    testError = false;
    const testing = click("test-conn"); await tick();
    const count = calls.length;
    await click("test-conn");
    assert.equal(calls.length, count);
    assert.equal(fields.get("sync_url").readOnly, true);
    finishTest(); await testing;
    // Verified: the form folds to a summary of host and account, without the path or the password.
    assert.equal(formOpen(), false, "成功后收起表单");
    assert.match(connectionSummary(saved.url, saved.username), /dav\.example\.com/);
    assert.match(markup, /dav\.example\.com · user/);
    assert.doesNotMatch(markup, /private\/dav/);
    assert.match(statuses.get("sync-conn-status").textContent, /Connected/);
    assert.match(markup, /data-kind="ok">Connected</);
    assert.equal(buttons.has("test-saved"), true);
    assert.equal(buttons.has("toggle-conn"), true);
});

test("摘要可展开编辑与收起；收起放弃未保存的改动，密码只显示占位", async () => {
    await showForm(true);
    assert.equal(fields.get("sync_url").value, "https://dav.example.com/private/dav");
    assert.equal(fields.get("sync_password").value, "", "密码不回显");
    await showForm(false);
    await showForm(true);
    fill("sync_url", "https://changed.test/dav"); fill("sync_password", "draft");
    // A sync that fails redraws the page: what is being edited is kept.
    await click("run-sync");
    assert.equal(fields.get("sync_url").value, "https://changed.test/dav", "同步失败重绘也保留草稿");
    assert.equal(fields.get("sync_password").value, "draft");
    assert.match(statuses.get("sync-run-status").textContent, /同步失败/);
    await showForm(false);
    await showForm(true);
    assert.equal(fields.get("sync_url").value, "https://dav.example.com/private/dav", "收起放弃未保存的改动");
    assert.equal(fields.get("sync_password").value, "");
});

test("摘要上的「测试连接」只测已保存的连接，并说出测得的状态", async () => {
    await showForm(false);
    const before = calls.length;
    testError = true;
    await click("test-saved");
    assert.deepEqual(calls.slice(before).map(c => c.cmd), ["test_sync_connection"]);
    assert.match(statuses.get("sync-conn-status").textContent, /连接失败/);
    assert.match(markup, /data-kind="error">Connection failed</);
    assert.equal(formOpen(), false);

    testError = false;
    const testing = click("test-saved"); await tick();
    assert.match(markup, /Connecting…/);
    finishTest(); await testing;
    assert.match(markup, /data-kind="ok">Connected</);
    assert.equal(buttons.get("test-saved").disabled, false);
});

test("改成连不上的连接并「保存并测试」后，摘要不再说已连接", async () => {
    // The saved connection passed a test a moment ago.
    assert.match(markup, /data-kind="ok">Connected</);
    await showForm(true);
    fill("sync_url", "https://changed.test/dav");
    testError = true;
    await click("test-conn");
    assert.equal(calls.slice(-2).map(c => c.cmd).join(), "save_sync_settings,test_sync_connection");
    assert.match(statuses.get("sync-conn-status").textContent, /连接失败/);
    // What was just saved is not the connection that passed: the summary says how this one did.
    assert.match(markup, /data-kind="error">Connection failed</);
    assert.doesNotMatch(markup, /data-kind="ok">Connected</);
    assert.equal(formOpen(), true, "表单留着，连接还没测通");
    testError = false;
});

test("连接摘要只留主机名与账号", () => {
    assert.equal(connectionSummary("https://dav.example.com/private/folder?token=1#x", "me@x.test"), "dav.example.com · me@x.test");
    assert.equal(connectionSummary("https://user:secret@dav.example.com/dav", "user"), "dav.example.com · user");
    assert.equal(connectionSummary("dav.example.com/dav", ""), "dav.example.com");
    assert.equal(connectionSummary("  ", ""), "");
    assert.equal(connectionSummary(undefined, undefined), "");
});
