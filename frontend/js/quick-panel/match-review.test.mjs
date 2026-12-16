import assert from "node:assert/strict";
import test from "node:test";
import {gridPlace} from "./layout.js";
import {installPanel} from "./panel-test-support.mjs";

// The review is the real center dialog, so it needs the panel's DOM and a host
// to ask for candidates and commits.
installPanel();
const {createDialogs} = await import("./dialogs.js");

const byId = id => document.getElementById(id);
const settle = (ms = 0) => new Promise(resolve => setTimeout(resolve, ms));
const named = (node, label) => [...node.querySelectorAll("button")]
    .find(button => button.getAttribute("aria-label") === label);
const file = path => ({kind: "file", path});
const SINGLE = {w: 1, h: 1};

const layout = {
    columns: 12, rows: 6,
    workspaces: [{id: 1, title: "默认", columns: 12, rows: 6}],
    groups: [],
    cards: [
        {id: 1, title: "WeChat", span: SINGLE, place: gridPlace(1, 0, 0, 1)},
        {id: 2, title: "Notes", span: SINGLE, place: gridPlace(1, 1, 0, 1)},
        {id: 3, title: "Report", span: SINGLE, place: gridPlace(1, 2, 0, 1)},
        {id: 4, title: "Bound", span: SINGLE, place: gridPlace(1, 3, 0, 1)},
        {id: 5, title: "Site", span: SINGLE, place: {kind: "dock", index: 0}},
    ],
    bindings: {4: file("C:\\bound.txt")},
    sync: {targets: {
        1: {shared: {kind: "application"}, pending: false},
        2: {shared: {kind: "file"}, pending: false},
        3: {shared: {kind: "file"}, pending: false},
        5: {shared: {kind: "web", url: "https://site.test"}, pending: true},
    }},
};
const SUGGESTED = {
    1: [
        {selection: 11, title: "WeChat", location: "C:\\Apps\\WeChat.lnk", confidence: "exact"},
        {selection: 12, title: "WeChat DevTools", location: "C:\\Apps\\devtools.lnk", confidence: "likely"},
    ],
    2: [
        {selection: 21, title: "notes.txt", location: "C:\\work\\notes.txt", confidence: "exact"},
        {selection: 22, title: "notes.txt", location: "C:\\home\\notes.txt", confidence: "exact"},
    ],
    3: [],
};
const PICKED = {
    file: {id: 31, target: file("C:\\docs\\report.docx"), title: "report.docx"},
    directory: null,
};
const calls = [];
globalThis.__TAURI__ = {core: {
    async invoke(command, args) {
        calls.push({command, args});
        switch (command) {
            case "quick_panel_suggest": return {id: args.id, suggestions: SUGGESTED[args.id] ?? []};
            case "quick_panel_pick": return PICKED[args.kind] ?? null;
            case "quick_panel_cancel_search": return;
            case "quick_panel_search": return;
            case "quick_panel_choose": throw new Error("not looked up in this test");
            default: throw new Error(command);
        }
    },
    Channel: class {
        constructor(receive) { this.receive = receive; }
        send(batch) { this.receive(batch); }
    },
}};

const commits = [];
const dialogs = createDialogs({
    state: () => ({epoch: 7, layout, fullLayout: layout, recovery: null}),
    commit: async edit => { commits.push(edit); return true; },
    commitBatch: async bindings => { commits.push({kind: "rebind_batch", bindings}); return true; },
    pick: (epoch, kind) => globalThis.__TAURI__.core.invoke("quick_panel_pick", {epoch, kind}),
    isCurrent: () => true, busy: () => false, failed: () => new Set(),
});
const [wechat, notes, report, bound] = layout.cards;
const rows = () => [...byId("dialog-body").querySelectorAll(".qp-match-row")];
const save = () => byId("dialog-actions").children.at(-1);

test("a review goes through the cards together and binds what was chosen in one commit", async () => {
    dialogs.matchAll([wechat, notes, report]);
    assert.equal(byId("dialog").open, true);
    assert.equal(byId("dialog-title").textContent, "智能匹配未绑定项（3）");
    assert.equal(byId("dialog").classList.contains("qp-dialog-wide"), true);
    assert.equal(rows().length, 3);
    // Nothing is chosen, and nothing can be, until the candidates are in.
    assert.equal(save().textContent, "绑定所选（0）");
    assert.equal(save().disabled, true);
    assert.ok(rows().every(row => row.querySelector(".qp-match-status").textContent === "正在匹配…"));
    assert.deepEqual(calls.filter(call => call.command === "quick_panel_suggest").map(call => call.args.id), [1, 2, 3]);

    await settle();
    // One candidate with the card's own name is chosen for the user. Several
    // that are as sure as each other are not, and nor is a card with none.
    assert.equal(rows()[0].querySelector("select").value, "0");
    assert.equal(rows()[1].querySelector("select").value, "");
    assert.equal(rows()[2].querySelector("select"), null);
    assert.equal(rows()[2].querySelector(".qp-match-status").textContent, "未找到相似项，可手动选择。");
    assert.equal(save().textContent, "绑定所选（1）");
    assert.equal(save().disabled, false);
    // Where each candidate is tells ones with one name apart, and one with the
    // card's own name says so.
    assert.equal(rows()[0].querySelector(".qp-match-path").textContent, "C:\\Apps\\WeChat.lnk");
    assert.deepEqual([...rows()[1].querySelector("select").children].map(option => option.textContent),
        ["跳过", "notes.txt — C:\\work\\notes.txt · 同名", "notes.txt — C:\\home\\notes.txt · 同名"]);

    // Choosing from the list is what is bound.
    const second = rows()[1].querySelector("select");
    second.value = "1";
    second.emit("change", {});
    assert.equal(rows()[1].querySelector(".qp-match-path").textContent, "C:\\home\\notes.txt");
    assert.equal(save().textContent, "绑定所选（2）");

    // A card with no candidate is looked up in a search of its own row, or
    // through a file dialog.
    named(rows()[2], "手动选择").emit("click", {});
    const manual = rows()[2].querySelector(".qp-match-manual");
    assert.equal(manual.hidden, false);
    assert.equal(manual.querySelector("input") != null, true);
    assert.deepEqual([...manual.querySelectorAll("button")].map(button => button.getAttribute("aria-label")).slice(-3),
        ["应用快捷方式", "文件", "文件夹"]);
    named(manual, "文件").emit("click", {});
    await settle();
    assert.equal(rows()[2].querySelector(".qp-match-chosen").textContent, "report.docx");
    assert.equal(rows()[2].querySelector(".qp-match-path").textContent, "C:\\docs\\report.docx");
    assert.equal(manual.hidden, true, "the row's search closes on a choice");
    assert.equal(save().textContent, "绑定所选（3）");

    // One list, one commit, in the order the cards are laid out.
    byId("form").emit("submit", {preventDefault() {}});
    await settle();
    assert.deepEqual(commits, [{kind: "rebind_batch", bindings: [
        {id: 1, selection: 11}, {id: 2, selection: 22}, {id: 3, selection: 31},
    ]}]);
});

test("skipping a card leaves it out of the commit", async () => {
    commits.length = 0;
    dialogs.matchAll([wechat, notes]);
    await settle();
    // A candidate with its own name was chosen for the first card. The user decides against it.
    const first = rows()[0].querySelector("select");
    first.value = "";
    first.emit("change", {});
    assert.equal(rows()[0].querySelector(".qp-match-path").textContent, "");
    assert.equal(save().textContent, "绑定所选（0）");
    assert.equal(save().disabled, true);

    // A candidate chosen on the other card, then skipped again.
    const second = rows()[1].querySelector("select");
    second.value = "1";
    second.emit("change", {});
    assert.equal(save().textContent, "绑定所选（1）");
    second.value = "";
    second.emit("change", {});
    assert.equal(rows()[1].querySelector(".qp-match-path").textContent, "");
    assert.equal(save().textContent, "绑定所选（0）");

    // One chosen again is bound, and the skipped card is left alone.
    second.value = "1";
    second.emit("change", {});
    byId("form").emit("submit", {preventDefault() {}});
    await settle();
    assert.deepEqual(commits, [{kind: "rebind_batch", bindings: [{id: 2, selection: 22}]}]);
});

test("a choice made by hand can be put back, and only one row's search is live", async () => {
    dialogs.matchAll([notes, report]);
    await settle();
    // Two as sure as each other: nothing is chosen until the user picks.
    assert.equal(save().textContent, "绑定所选（0）");

    named(rows()[0], "手动选择").emit("click", {});
    const first = rows()[0].querySelector(".qp-match-manual");
    assert.equal(first.hidden, false);
    named(rows()[1], "手动选择").emit("click", {});
    const second = rows()[1].querySelector(".qp-match-manual");
    assert.equal(second.hidden, false);
    assert.equal(first.hidden, true, "a search in another row closes this one");

    named(second, "文件").emit("click", {});
    await settle();
    assert.equal(rows()[1].querySelector(".qp-match-chosen").textContent, "report.docx");
    assert.equal(save().textContent, "绑定所选（1）");
    named(rows()[1], "重新选择").emit("click", {});
    assert.equal(rows()[1].querySelector(".qp-match-chosen"), null);
    assert.equal(rows()[1].querySelector(".qp-match-status").textContent, "未找到相似项，可手动选择。");
    assert.equal(save().textContent, "绑定所选（0）");

    // A cancelled file dialog changes nothing.
    named(rows()[0], "手动选择").emit("click", {});
    named(rows()[0].querySelector(".qp-match-manual"), "文件夹").emit("click", {});
    await settle();
    assert.equal(rows()[0].querySelector(".qp-match-chosen"), null);
    assert.equal(byId("dialog-message").textContent, "");
});

test("a card with nothing to open it opens on what it could be bound to", async () => {
    calls.length = 0;
    commits.length = 0;
    dialogs.pickTarget({card: wechat});
    const field = byId("dialog-body").querySelector("input");
    assert.equal(field.value, "WeChat", "its own name is what is looked for");
    await settle(120);
    assert.deepEqual(calls.filter(call => call.command === "quick_panel_suggest").map(call => call.args), [
        {epoch: 7, revision: undefined, id: 1},
    ]);
    const results = byId("dialog-body").querySelector(".qp-search-results");
    assert.deepEqual([...results.children].map(row => row.querySelector("strong").textContent),
        ["WeChat", "WeChat DevTools"]);
    // A candidate is chosen with one click.
    results.children[1].emit("click", {});
    await settle();
    assert.deepEqual(commits, [{kind: "rebind", id: 1, selection: 12}]);
});

test("a card that opens is relocated without looking for what it could be", async () => {
    calls.length = 0;
    dialogs.pickTarget({card: bound});
    await settle(120);
    assert.equal(calls.some(call => call.command === "quick_panel_suggest"), false);
    assert.equal(byId("dialog-body").querySelector(".qp-search-results").children.length, 0);
});
