import assert from "node:assert/strict";
import {beforeEach, test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The preview of a note's text on a recording host (0.31.10): what it asks for, what
// it shows, and what it lets the pointer and the keyboard do. The sidebar's own tests
// have it wired to the list; these are the preview's own ways.
const panel = installPanel();
// The preview of a note, as the page has it, and something outside it to hold the keyboard.
const pane = panel.byId.get("note-preview");
const title = panel.byId.get("preview-note-title");
const body = panel.byId.get("preview-note-body");
const closeButton = panel.byId.get("preview-note-close");
const outside = panel.byId.get("options-button");

const note = (id, fields = {}) => ({id, title: "", summary: "", color: "theme", visible: false, revision: 1, ...fields});
const first = note("a", {title: "买菜", visible: true});
const second = note("b", {title: "周会"});
// A note as the command gives it over IPC: the entity is serialized in camelCase.
const text = id => ({id, content: `${id} 的全文\n第二行\n第三行`, updatedAt: 1});

// What the host answers each read with, in order; an unanswered queue gives the note's text.
const DEFAULT = Symbol("default");
const asked = [];
const answers = [];
let epoch = 1;
globalThis.__TAURI__ = {core: {invoke(command, args) {
    assert.equal(command, "get_sticky_note");
    asked.push(args.id);
    const answer = answers.shift() ?? DEFAULT;
    return answer === DEFAULT ? Promise.resolve(text(args.id)) : answer(args);
}}};
// What the page has that the stand-in DOM does not. The selection is the test's to see.
const selected = [];
Object.assign(globalThis, {
    addEventListener() {},
    getSelection: () => ({selectAllChildren: node => selected.push(node)}),
});

const {createNotePreview} = await import("./note-preview.js");
const {setLang} = await import("../i18n/index.js");

// One preview for every test: its listeners are on the one element the page has, and
// a second instance would answer to the same events. Each test starts with it closed.
const focused = [], reread = [];
let dialog = false;
const preview = createNotePreview({
    epoch: () => epoch, focus: id => focused.push(id), reread: () => reread.push(true), isDialogOpen: () => dialog,
});

beforeEach(() => {
    preview.reset();
    document.activeElement = document.body;
    dialog = false;
    epoch = 1;
    setLang("zh");
    asked.length = 0;
    answers.length = 0;
    selected.length = 0;
    focused.length = 0;
    reread.length = 0;
    pane.box.width = 0;
});

const settle = async (rounds = 2) => { for (let i = 0; i < rounds; i++) await new Promise(resolve => setImmediate(resolve)); };
const shown = () => [pane.hidden, pane.dataset.sidebarItem];
const says = () => [body.dataset.state, body.textContent];
/** Hover `note` for as long as it takes for its preview to show. */
async function hover(preview, note, t) {
    preview.enter(note);
    t.mock.timers.tick(350);
    await settle();
}
/** A key over `target`: whether the panel was kept from it, and whether its default was. */
function key(target, event) {
    const done = {stopped: false, prevented: false};
    target.emit("keydown", {...event,
        preventDefault() { done.prevented = true; },
        stopPropagation() { done.stopped = true; },
    });
    return [done.stopped, done.prevented];
}

test("resting on a card reads the note once and shows its whole text; moving to another card shows that one, and a pointer passing through shows nothing", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    preview.enter(first);
    t.mock.timers.tick(349);
    assert.deepEqual([shown(), asked], [[true, undefined], []], "the pointer rests a moment before a line is read");
    t.mock.timers.tick(1);
    await settle();
    assert.deepEqual([shown(), title.textContent, says(), asked], [[false, "note:a"], "买菜", ["text", text("a").content], ["a"]]);
    // Resting on the same card again is not another read.
    preview.enter(first);
    await settle();
    assert.deepEqual(asked, ["a"]);
    // The pointer goes: the preview follows after a buffer, with the time to reach the text.
    preview.leave();
    t.mock.timers.tick(239);
    assert.equal(pane.hidden, false);
    t.mock.timers.tick(1);
    assert.deepEqual([shown(), says()], [[true, undefined], [undefined, ""]], "and keeps nothing of the text");

    // Through and past the next card: nothing is read.
    preview.enter(second);
    t.mock.timers.tick(100);
    preview.leave();
    t.mock.timers.tick(1000);
    assert.deepEqual([shown(), asked], [[true, undefined], ["a"]]);
    await hover(preview, second, t);
    assert.deepEqual([shown(), title.textContent, asked], [[false, "note:b"], "周会", ["a", "b"]]);
});

test("the pointer may go from the card into the text and back; selecting text there is not leaving", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    await hover(preview, first, t);
    // Off the card, and into the text before the buffer runs out.
    preview.leave();
    t.mock.timers.tick(100);
    pane.emit("pointerenter");
    t.mock.timers.tick(1000);
    assert.equal(pane.hidden, false, "the pointer is on the text: it stays");
    pane.emit("pointerleave");
    t.mock.timers.tick(239);
    assert.equal(pane.hidden, false);
    t.mock.timers.tick(1);
    assert.equal(pane.hidden, true, "off both, it goes after the buffer");

    // A selection is dragged out of the text: the pointer leaves it, and that is not leaving.
    await hover(preview, first, t);
    preview.leave();
    pane.emit("pointerenter");
    pane.emit("pointerdown", {button: 0});
    pane.emit("pointerleave");
    t.mock.timers.tick(1000);
    assert.equal(pane.hidden, false, "not while the selection is under way");
    document.fire("pointerup");
    t.mock.timers.tick(239);
    assert.equal(pane.hidden, false);
    t.mock.timers.tick(1);
    assert.equal(pane.hidden, true, "once it is over, the buffer starts");
    // Another button is no selection.
    await hover(preview, first, t);
    pane.emit("pointerdown", {button: 2});
    preview.leave();
    t.mock.timers.tick(240);
    assert.equal(pane.hidden, true);
});

test("keys over the text are the text's: they scroll and select it and never reach the panel; Escape hands the keyboard back to the card", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    preview.open(first);
    await settle();
    closeButton.focus();
    for (const [keyName, fields] of [["ArrowDown", {}], ["ArrowUp", {}], ["PageDown", {}], ["Home", {}], ["End", {}],
        ["Control", {ctrlKey: true}], ["Shift", {shiftKey: true}], ["Meta", {metaKey: true}],
        ["c", {ctrlKey: true}], ["c", {metaKey: true}]]) {
        assert.deepEqual(key(pane, {key: keyName, ...fields}), [true, false], `${keyName}: kept from the panel, its default kept`);
    }
    // All of the note, and nothing but it.
    assert.deepEqual([key(pane, {key: "a", ctrlKey: true}), selected], [[true, true], [body]]);
    key(pane, {key: "a", ctrlKey: true});
    assert.deepEqual(selected, [body, body]);
    // Any other key is nobody's here, and an input method's keys are its own.
    for (const event of [{key: "Enter"}, {key: "c"}, {key: "Alt", altKey: true}, {key: "a", isComposing: true}, {key: "Process", keyCode: 229}]) {
        assert.deepEqual(key(pane, event), [false, false], event.key);
    }
    // The wheel over the text scrolls the text.
    let rolled = false;
    pane.emit("wheel", {stopPropagation() { rolled = true; }});
    assert.equal(rolled, true);

    assert.deepEqual([key(pane, {key: "Escape"}), shown(), focused], [[true, true], [true, undefined], ["a"]],
        "closed, and the keyboard is back on the card");
});

test("Preview keeps the text on show through the pointer and the keyboard coming and going; its close button and Escape let it go", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    preview.open(first);
    await settle();
    assert.deepEqual([shown(), focused, document.activeElement], [[false, "note:a"], [], closeButton]);
    preview.leave();
    pane.emit("pointerleave");
    body.focus();
    outside.focus();
    t.mock.timers.tick(5000);
    assert.equal(pane.hidden, false, "opened on purpose, it stays");
    assert.equal(preview.escape(), true, "the caller is told there was one to close");
    assert.deepEqual([shown(), focused], [[true, undefined], ["a"]], "closed from wherever the keyboard was, it goes back to the card");
    assert.equal(preview.escape(), false, "with nothing on show, Escape is somebody else's");

    preview.open(second);
    await settle();
    closeButton.emit("click");
    assert.deepEqual([shown(), says()], [[true, undefined], [undefined, ""]]);
});

test("a hovered preview stays while a menu opened in it is on show, and goes once the menu is done", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    await hover(preview, first, t);
    // The menu window takes the pointer off the preview.
    preview.lock();
    preview.leave();
    pane.emit("pointerleave");
    t.mock.timers.tick(5000);
    assert.equal(pane.hidden, false, "what it shows stays until the menu is done");
    preview.unlock();
    t.mock.timers.tick(239);
    assert.equal(pane.hidden, false);
    t.mock.timers.tick(1);
    assert.equal(pane.hidden, true, "then it goes as a hover does");
});

test("the keyboard coming into a hovered preview keeps it there; leaving it closes it after the buffer", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    await hover(preview, first, t);
    preview.leave();
    body.focus();
    t.mock.timers.tick(5000);
    assert.equal(pane.hidden, false, "the keyboard is in the text");
    outside.focus();
    t.mock.timers.tick(239);
    assert.equal(pane.hidden, false);
    t.mock.timers.tick(1);
    assert.equal(pane.hidden, true);
});

test("nothing shows under a dialog; a note that cannot be read says so, and one that is gone closes the preview", async () => {
    dialog = true;
    preview.enter(first);
    await settle();
    preview.open(first);
    assert.deepEqual([shown(), asked], [[true, undefined], []], "nothing is shown under a dialog");

    dialog = false;
    answers.push(() => Promise.reject(new Error("database is locked")));
    preview.open(first);
    await settle();
    assert.deepEqual(says(), ["missing", "无法读取这条便签。"]);
    answers.push(() => Promise.resolve(null));
    preview.open(second);
    await settle();
    assert.equal(pane.hidden, true, "there is no note to show");
});

test("a text on its way to a note that is no longer on show does not land in the one that is", async () => {
    let late;
    answers.push(() => new Promise(resolve => { late = resolve; }), DEFAULT);
    preview.open(first);
    await settle();
    assert.equal(says()[0], "loading");
    preview.open(second);
    await settle();
    assert.deepEqual([shown(), says()], [[false, "note:b"], ["text", text("b").content]]);
    late(text("a"));
    await settle();
    assert.equal(says()[1], text("b").content, "the first note's text arrives late and is dropped");
});

test("drawn again in another language, what is said that is not the text is in it", async () => {
    setLang("en");
    try {
        preview.label();
        assert.deepEqual([closeButton.getAttribute("aria-label"), pane.getAttribute("aria-label")], ["Close", "Preview"]);
        answers.push(() => new Promise(() => {}));
        preview.open(first);
        assert.equal(says()[1], "Loading…");
        answers.push(() => Promise.reject(new Error("x")));
        preview.open(second);
        await settle();
        assert.deepEqual([says()[1], title.textContent], ["This note could not be read.", "周会"]);
        answers.push(() => Promise.resolve({id: "c", content: "  \n", updatedAt: 1}));
        preview.open(note("c"));
        await settle();
        assert.deepEqual([says()[1], title.textContent], ["Blank note", "Blank note"], "a note that never got text, and one without so much as a title");
    } finally {
        setLang("zh");
    }
});

test("the width it was drawn at is told to the notice at the foot of the panel, and forgotten once the preview goes", async () => {
    const told = () => document.documentElement.style["--qp-preview-width"];
    pane.box.width = 340;
    preview.open(first);
    assert.equal(told(), "340px", "the notice stops short of the preview: it reads the width from the root");
    pane.box.width = 210;
    preview.refit();
    assert.equal(told(), "210px", "the window was made narrow, and the preview with it");
    preview.close();
    assert.equal(told(), "", "nothing on show, nothing to stop short of");
});
