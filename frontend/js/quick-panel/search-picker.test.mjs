import assert from "node:assert/strict";
import test from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The search field is the real one the panel's dialogs mount, so it needs
// their DOM and a host to ask.
installPanel();
const {mountSearch} = await import("./search-picker.js");

const searches = [];
const cancellations = [];
globalThis.__TAURI__ = {core: {
    async invoke(command, args) {
        if (command === "quick_panel_search") {
            searches.push(args);
            return;
        }
        if (command === "quick_panel_cancel_search") {
            cancellations.push(args.seq);
            return;
        }
        throw new Error(command);
    },
    // What the host sends its batches through.
    Channel: class {
        constructor(receive) { this.receive = receive; }
        send(batch) { this.receive(batch); }
    },
}};

const settle = (ms = 120) => new Promise(resolve => setTimeout(resolve, ms));
const field = mount => mount.querySelector("input");
const listed = mount => [...mount.querySelector(".qp-search-results").children];
const notice = mount => mount.querySelector(".qp-search-status").textContent;

/** Mount the field on its own, as a dialog does, and report what is chosen. */
function picker(options) {
    const mount = document.createElement("div");
    document.body.append(mount);
    const choices = [];
    const cancel = mountSearch({container: mount, epoch: 1, choose: async (...args) => choices.push(args), ...options});
    return {mount, choices, cancel};
}

test("a field that starts with a name looks the name up at once", async () => {
    const {mount, choices, cancel} = picker({initial: "WeChat"});
    assert.equal(field(mount).value, "WeChat");
    await settle();
    assert.deepEqual(searches.map(search => search.query), ["WeChat"]);
    const search = searches.at(-1);
    search.batch.send({seq: search.seq, offset: 0, files: false,
        results: [{title: "WeChat", location: "C:\\WeChat.lnk", iconPath: "C:\\WeChat.lnk"}]});
    search.batch.send({seq: search.seq, offset: 1, files: true, results: []});
    assert.equal(listed(mount).length, 1);
    assert.equal(notice(mount), "", "found something, so nothing to say");

    // Enter picks what the keyboard is on, as the search result it is.
    field(mount).emit("keydown", {key: "Enter"});
    await settle(0);
    assert.deepEqual(choices, [[{kind: "result", seq: search.seq, index: 0}, false]]);
    cancel();
});

test("a field that starts with a path or an address does not search for it", async () => {
    const before = searches.length;
    const {mount, cancel} = picker({initial: "https://example.com/docs"});
    await settle();
    assert.equal(searches.length, before);
    // It is used as what it is instead.
    assert.equal(mount.querySelectorAll("button")[0].hidden, false);
    cancel();
});

test("suggested candidates lead the list, each target once, and choosing one names its selection", async () => {
    let offer;
    const {mount, choices, cancel} = picker({
        initial: "WeChat", lead: new Promise(resolve => { offer = resolve; }),
    });
    await settle();
    // The search has listed a result by the time the suggestions come in.
    const search = searches.at(-1);
    search.batch.send({seq: search.seq, offset: 0, files: false, results: [
        {title: "WeChat", location: "C:\\WeChat.lnk"},
        {title: "WeChat DevTools", location: "C:\\devtools.lnk"},
    ]});
    assert.deepEqual(listed(mount).map(row => row.querySelector("strong").textContent), ["WeChat", "WeChat DevTools"]);

    offer([
        {selection: 11, title: "WeChat", location: "C:\\WeChat.lnk", confidence: "exact"},
        {selection: 12, title: "WeChat (UWP)", location: "shell:AppsFolder\\Tencent!App", confidence: "likely"},
    ]);
    await settle(0);
    assert.deepEqual(listed(mount).map(row => row.querySelector("strong").textContent),
        ["WeChat", "WeChat (UWP)", "WeChat DevTools"], "the suggestion takes the place of the same result");
    assert.equal(listed(mount)[0].getAttribute("aria-selected"), "true", "the nearest match is where the keyboard starts");
    assert.deepEqual([listed(mount)[0].querySelector(".qp-candidate-level").dataset.level,
        listed(mount)[0].querySelector(".qp-candidate-level").textContent], ["exact", "同名"]);
    assert.equal(listed(mount)[1].querySelector(".qp-candidate-level").textContent, "相近");
    assert.equal(listed(mount)[2].querySelector(".qp-candidate-level"), null, "a search result is not a suggestion");

    field(mount).emit("keydown", {key: "Enter"});
    await settle(0);
    assert.deepEqual(choices, [[{kind: "selection", selection: 11, title: "WeChat"}, false]]);

    // Arrows reach the results below the suggestions.
    field(mount).emit("keydown", {key: "ArrowDown"});
    field(mount).emit("keydown", {key: "ArrowDown"});
    field(mount).emit("keydown", {key: "Enter"});
    await settle(0);
    assert.deepEqual(choices[1], [{kind: "result", seq: search.seq, index: 1}, false]);
    cancel();
});

test("a suggestion arriving after an empty search replaces the notice that nothing was found", async () => {
    let offer;
    const {mount, cancel} = picker({initial: "Note", lead: new Promise(resolve => { offer = resolve; })});
    await settle();
    const search = searches.at(-1);
    search.batch.send({seq: search.seq, offset: 0, files: false, results: []});
    search.batch.send({seq: search.seq, offset: 0, files: true, results: []});
    assert.equal(notice(mount), "未找到可固定的结果。");
    offer([{selection: 21, title: "Note", location: "C:\\Notes\\Note.txt", confidence: "exact"}]);
    await settle(0);
    assert.equal(notice(mount), "");
    assert.equal(listed(mount).length, 1);
    cancel();
});

test("typing looks the new text up and keeps the suggestions, and closes what was in flight", async () => {
    let offer;
    const {mount, cancel} = picker({initial: "Note", lead: new Promise(resolve => { offer = resolve; })});
    await settle();
    const first = searches.at(-1);
    offer([{selection: 21, title: "Note", location: "C:\\Notes\\Note.txt", confidence: "exact"}]);
    await settle(0);
    const second = first.seq + 1;
    field(mount).value = "Notes";
    field(mount).emit("input", {});
    assert.ok(cancellations.includes(second), "the search in flight is cancelled");
    await settle();
    assert.equal(searches.at(-1).query, "Notes");
    first.batch.send({seq: first.seq, offset: 0, files: false, results: [
        {title: "Late", location: "C:\\late.lnk"}]});
    await settle(0);
    assert.deepEqual(listed(mount).map(row => row.querySelector("strong").textContent), ["Note"],
        "a late batch of the old search is dropped");
    cancel();
});
