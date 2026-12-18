import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The panel's own name for what the pointer rests on or the keyboard is on (0.31.13): where it
// goes, what it names, and when it shows and goes. The browser's tooltip has no part in it.
// A card that shows a name says nothing more while the name is whole, and the name in full over
// the name once it is cut off (0.31.21).

const panel = installPanel();
const {placeLabel, setLabel, hideLabel, holdLabels, releaseLabels, SHOW_DELAY, HIDE_DELAY} = await import("./name-label.js");
const label = panel.byId.get("label");

const viewport = {width: 864, height: 592};
const size = {width: 80, height: 24};
const cell = (left, top, parent = panel.grid, width = 64, height = 64) => {
    const node = document.createElement("button");
    node.dataset.object = String(left);
    node.box = {left, top, width, height};
    parent.append(node);
    return node;
};
/** A card of the board as name-label.js sees it: said `text` in full, showing a name as wide as
 *  `show` in a room `hold` wide, at `at`. `state` is the line under the name saying what is the
 *  matter with the card; `shown` false is a card that draws no name, as the Dock's do not. The
 *  card stands 64 tall with the last of its text a few pixels above its foot. */
function card(text, {show = 0, hold = 56, at = {left: 100, top: 250}, state = null, shown = true} = {}) {
    const control = cell(at.left - 2, at.top - (state ? 34 : 46), panel.grid, 60, 64);
    control.dataset.label = text;
    control.dataset.labelOver = "";
    const name = document.createElement("span");
    name.className = "qp-card-name";
    name.box = {left: at.left, top: at.top, width: hold, height: 13};
    name.scrollWidth = show;
    name.clientWidth = hold;
    name.checkVisibility = () => shown;
    control.append(name);
    if (state) {
        const line = document.createElement("span");
        line.className = "qp-card-state";
        line.box = {left: at.left, top: at.top + 15, width: state.hold, height: 11};
        line.scrollWidth = state.show;
        line.clientWidth = state.hold;
        control.append(line);
    }
    return control;
}
const whole = {show: 30};
const cut = {show: 190};
const keyboard = node => {
    const matches = node.matches.bind(node);
    node.matches = selector => selector === ":focus-visible" || matches(selector);
    return node;
};
const onShow = () => [label.shown, label.textContent];
// Each test starts with nothing rested on and nothing on show, and leaves it so.
const clean = t => { hideLabel(); t.after(hideLabel); };
const sized = () => Object.assign(label.box, size);

test("a name goes under what it names, centred on it, and stays inside the panel", () => {
    assert.deepEqual(placeLabel({anchor: {left: 100, top: 200, width: 64, height: 64}, size, viewport}), {left: 92, top: 268});
    // At either edge it slides in from the edge; a name wider than the panel starts at the edge.
    assert.deepEqual(placeLabel({anchor: {left: 0, top: 40, width: 32, height: 32}, size, viewport}), {left: 8, top: 76});
    assert.deepEqual(placeLabel({anchor: {left: 840, top: 40, width: 24, height: 32}, size, viewport}), {left: 776, top: 76});
    assert.deepEqual(placeLabel({anchor: {left: 400, top: 40, width: 64, height: 64}, size: {...size, width: 900}, viewport}),
        {left: 8, top: 108});
});

test("with no room under it a name goes over; the Dock's always do, for under them is the window's edge", () => {
    const low = {left: 100, top: 560, width: 64, height: 64};
    assert.equal(placeLabel({anchor: low, size, viewport}).top, 532);
    assert.equal(placeLabel({anchor: {left: 100, top: 200, width: 64, height: 64}, size, viewport, side: "top"}).top, 172);
    // Over, with no room over either: as far up as the panel keeps clear.
    assert.equal(placeLabel({anchor: {left: 100, top: 10, width: 64, height: 20}, size, viewport, side: "top"}).top, 8);
});

test("what a thing is named is kept for the label; nothing is left to the browser's own tooltip", () => {
    const node = document.createElement("button");
    node.setAttribute("title", "the browser's");
    setLabel(node, "Visual Studio Code");
    assert.deepEqual([node.dataset.label, node.hasAttribute("title")], ["Visual Studio Code", false]);
    // Named again without a name: the one it had does not stay.
    setLabel(node, "");
    assert.equal(node.hasAttribute("data-label"), false);
    setLabel(node, "微信");
    setLabel(node, "微信");
    assert.equal(node.dataset.label, "微信");
});

test("a name shows once the pointer has rested on the thing, and goes a moment after it leaves", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const card = cell(1, 0);
    setLabel(card, "Visual Studio Code");
    sized();
    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY - 1);
    assert.equal(label.shown, false, "a pointer passing through says nothing");
    t.mock.timers.tick(1);
    assert.deepEqual(onShow(), [true, "Visual Studio Code"]);
    assert.deepEqual([label.style.left, label.style.top], ["8px", "68px"], "under the card, centred, kept off the edge");

    // Moving on within the card is not leaving it.
    const art = cell(1, 0, card);
    card.emit("pointerout", {target: card, relatedTarget: art});
    card.emit("pointerover", {target: art});
    t.mock.timers.tick(60_000);
    assert.equal(label.shown, true);

    // Off the card: the name stays long enough to come back, then goes.
    card.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(HIDE_DELAY - 1);
    assert.equal(label.shown, true);
    t.mock.timers.tick(1);
    assert.equal(label.shown, false);
});

test("a sweep across the board says nothing, and from one thing to the next the first name goes before the other comes", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const first = cell(1, 0), second = cell(2, 64);
    setLabel(first, "微信");
    setLabel(second, "腾讯会议");
    first.emit("pointerover");
    first.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, false, "not rested on long enough");

    first.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.textContent, "微信");
    second.emit("pointerover");
    t.mock.timers.tick(HIDE_DELAY);
    assert.equal(label.shown, false, "the first name does not linger over the second thing");
    t.mock.timers.tick(SHOW_DELAY - HIDE_DELAY);
    assert.deepEqual(onShow(), [true, "腾讯会议"]);

    // Onto something that says nothing at all.
    second.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(HIDE_DELAY);
    assert.equal(label.shown, false);
});

test("a thing with no name says nothing, and one gone before the rest is up says nothing either", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const plain = cell(1, 0), going = cell(2, 64);
    plain.emit("pointerover");
    going.emit("pointerover");
    going.remove();
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, false);
});

test("the Dock's names go over the icon", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const slot = document.createElement("div");
    panel.byId.get("dock").append(slot);
    const card = cell(3, 520, slot);
    setLabel(card, "Google Chrome");
    sized();
    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    // 520 - 4 - 24: over the icon, not under it where the window ends.
    assert.equal(label.style.top, "492px");
});

test("the keyboard's name is there at once, and goes with the keyboard", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const card = cell(1, 0);
    setLabel(card, "网易云音乐");
    // Where the page puts the focus itself, the focus is not one the keyboard shows.
    card.focus();
    assert.equal(label.shown, false);
    const matches = card.matches.bind(card);
    card.matches = selector => selector === ":focus-visible" || matches(selector);
    // On to the next thing and back by the keyboard: there the name is, at once.
    panel.body.focus();
    card.focus();
    assert.deepEqual(onShow(), [true, "网易云音乐"]);
    card.emit("focusout", {relatedTarget: null});
    assert.equal(label.shown, false);
});

test("while a drag is under way nothing is named, and a press or a scroll puts a name away", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const card = cell(1, 0);
    setLabel(card, "微信");
    holdLabels();
    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, false, "a pointer carrying a card is no rest on what it passes");
    releaseLabels();
    card.emit("pointerout", {relatedTarget: null});
    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, true);

    document.fire("scroll");
    assert.equal(label.shown, false, "what the name was put next to has moved");
    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    document.fire("pointerdown");
    assert.equal(label.shown, false);

    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    holdLabels();
    assert.equal(label.shown, false);
    hideLabel();
    // What was on its way is called off too: nothing shows later.
    releaseLabels();
    card.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY / 2);
    hideLabel();
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, false);
});

test("over the text it stands for: centred on the name, and never under the foot of the card", () => {
    const name = {left: 100, top: 250, width: 56, height: 13};
    // The name is 5 above the card's foot, at 268.
    const cardBox = {left: 98, top: 204, width: 60, height: 64};
    const line = {width: 160, height: 23};
    // The name's own place — its centre — and so neither the icon above it nor anything under the card.
    assert.deepEqual(placeLabel({anchor: name, size: line, viewport, mode: "over", within: cardBox}), {left: 48, top: 245});
    // Two lines, centred, would hang under the card (237 + 39 is past 268): they keep above the card's foot.
    assert.equal(placeLabel({anchor: name, size: {width: 160, height: 39}, viewport, mode: "over", within: cardBox}).top, 229);
    // The name and the line under it, both as far down as the card has them, with two lines of
    // name over them: above the foot as well.
    assert.equal(placeLabel({anchor: {left: 300, top: 239, width: 56, height: 26}, size: {width: 160, height: 39}, viewport,
        mode: "over", within: {...cardBox, left: 298}}).top, 229);
    // A name taller than the card itself: from the foot up, over the row above if it must.
    assert.equal(placeLabel({anchor: name, size: {width: 160, height: 75}, viewport, mode: "over", within: cardBox}).top, 193);
    // Near an edge the name comes in: from the left, from the right, from the top, from the foot of the panel.
    assert.equal(placeLabel({anchor: {...name, left: 0}, size: line, viewport, mode: "over", within: cardBox}).left, 8);
    assert.equal(placeLabel({anchor: {...name, left: 808}, size: line, viewport, mode: "over", within: cardBox}).left, 696);
    assert.equal(placeLabel({anchor: {...name, top: 12}, size: {width: 160, height: 39}, viewport, mode: "over",
        within: {...cardBox, top: 0, height: 30}}).top, 8);
    assert.equal(placeLabel({anchor: {...name, top: 570}, size: line, viewport, mode: "over",
        within: {...cardBox, top: 520}}).top, 561);
});

test("a card with a whole name says nothing; with its name cut off it says the name over the name, and gives it back when it goes", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const short = card("微信", whole), long = card("Visual Studio Code", {...cut, at: {left: 300, top: 250}});
    Object.assign(label.box, {width: 160, height: 23});
    // Rested on, reached by the keyboard: a whole name is already there on the card.
    short.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    keyboard(short).focus();
    assert.equal(label.shown, false, "a whole name is not said a second time");

    long.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY - 1);
    assert.equal(label.shown, false, "a pointer passing through says nothing, cut or not");
    t.mock.timers.tick(1);
    assert.deepEqual(onShow(), [true, "Visual Studio Code"]);
    assert.equal(long.classList.contains("qp-name-shown"), true, "the card's own name is out of sight under it");
    // Centred on the name, where the name was; the card and its icon have not moved.
    assert.deepEqual([label.style.left, label.style.top], ["248px", "245px"]);
    // Off the card: the name stays its moment of grace over the name, then goes, and the card has its name back.
    long.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(HIDE_DELAY - 1);
    assert.deepEqual([label.shown, long.classList.contains("qp-name-shown")], [true, true]);
    t.mock.timers.tick(1);
    assert.deepEqual([label.shown, long.classList.contains("qp-name-shown")], [false, false]);
});

test("more lines than one keep above the foot of the card, over its own icon, not under the card", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const long = card("Microsoft Visual Studio Code - Insiders 2024 年度最佳编辑器", cut);
    Object.assign(label.box, {width: 160, height: 39});
    long.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.deepEqual(onShow(), [true, "Microsoft Visual Studio Code - Insiders 2024 年度最佳编辑器"]);
    // The card's foot is at 268: two lines start 39 above it.
    assert.equal(label.style.top, "229px");
});

test("what is the matter with a card is said whole, over the card's text, when the name is cut off or that is", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    Object.assign(label.box, {width: 160, height: 23});
    // Nothing the matter cut off either: the card already says it all.
    const fine = card("微信 · 未绑定", {show: 24, state: {show: 34, hold: 56}});
    fine.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, false);

    // A name too long for the card, with nothing the matter: the name alone is cut off, and the
    // card's own two lines are the ones the full text stands over.
    const named = card("Visual Studio Code · 目标不可用", {show: 190, state: {show: 56, hold: 56}});
    named.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.deepEqual(onShow(), [true, "Visual Studio Code · 目标不可用"]);
    assert.equal(named.classList.contains("qp-name-shown"), true);

    // The name whole, and the line under it cut off: a folder's tiles have little room.
    const matter = card("微信 · 共享目标待审核，打开前需要确认", {show: 24, state: {show: 130, hold: 56}, at: {left: 300, top: 250}});
    matter.emit("pointerover");
    t.mock.timers.tick(HIDE_DELAY);
    t.mock.timers.tick(SHOW_DELAY - HIDE_DELAY);
    assert.deepEqual(onShow(), [true, "微信 · 共享目标待审核，打开前需要确认"]);
    // Over both lines: the name at 250..263 and the line under it at 265..276.
    assert.equal(label.style.top, "251.5px");
    assert.equal(named.classList.contains("qp-name-shown"), false, "the card it left has its text back");
});

test("a card that shows no name of its own — a Dock card, a large folder's tile — is named beside it as before, cut or not", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const slot = document.createElement("div");
    panel.byId.get("dock").append(slot);
    const docked = card("Google Chrome", {shown: false, ...cut, at: {left: 300, top: 520}});
    slot.append(docked);
    const tiled = card("RustRover 2026.3", {shown: false, ...cut});
    sized();
    docked.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    // 474 - 4 - 24: over the icon, as a Dock's names are, for under them is the window's edge.
    assert.deepEqual([onShow(), label.style.top, docked.classList.contains("qp-name-shown")], [[true, "Google Chrome"], "446px", false]);

    tiled.emit("pointerover");
    t.mock.timers.tick(HIDE_DELAY);
    t.mock.timers.tick(SHOW_DELAY - HIDE_DELAY);
    // 204 + 64 + 4: under the tile, which shows nothing to stand over.
    assert.deepEqual([onShow(), label.style.top, tiled.classList.contains("qp-name-shown")], [[true, "RustRover 2026.3"], "272px", false]);
});

test("back within the grace the name stays as it is; onto another card the first name goes, with its text back, before the other comes", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const first = card("Visual Studio Code", cut), second = card("RustRover 2026.3", {...cut, at: {left: 300, top: 250}});
    Object.assign(label.box, {width: 160, height: 23});
    first.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, true);

    // Off and back inside the grace: nothing closes, so nothing flickers over the name.
    first.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(HIDE_DELAY - 1);
    first.emit("pointerover");
    t.mock.timers.tick(60_000);
    assert.deepEqual([onShow(), first.classList.contains("qp-name-shown")], [[true, "Visual Studio Code"], true]);

    // Onto another card: the first name goes after the grace and the first card has its name
    // back; the second card waits for its rest with its own name still showing.
    second.emit("pointerover");
    t.mock.timers.tick(HIDE_DELAY);
    assert.deepEqual([label.shown, first.classList.contains("qp-name-shown"), second.classList.contains("qp-name-shown")], [false, false, false]);
    t.mock.timers.tick(SHOW_DELAY - HIDE_DELAY);
    assert.deepEqual([onShow(), second.classList.contains("qp-name-shown")], [[true, "RustRover 2026.3"], true]);
});

test("a press, a scroll, a drag or an edit under way puts the name away, and the card it covered has its name back at once", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const long = card("Visual Studio Code", cut);
    Object.assign(label.box, {width: 160, height: 23});
    const away = () => assert.deepEqual([label.shown, long.classList.contains("qp-name-shown")], [false, false]);
    const rested = () => { long.emit("pointerover"); t.mock.timers.tick(SHOW_DELAY); assert.equal(label.shown, true); };

    rested();
    holdLabels();
    away();
    releaseLabels();
    rested();
    document.fire("wheel");
    away();
    rested();
    document.fire("pointerdown");
    away();
    rested();
    document.fire("scroll");
    away();
});

test("the keyboard's name and the pointer's do not cover each other, and the keyboard's stays with the keyboard", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const under = card("Visual Studio Code", cut);
    const reached = keyboard(card("RustRover 2026.3", {...cut, at: {left: 300, top: 250}}));
    const plain = keyboard(card("微信", {...whole, at: {left: 500, top: 250}}));
    Object.assign(label.box, {width: 160, height: 23});

    // The pointer rests on one card, the keyboard reaches another: that name is there at once,
    // in the first one's place, and the first card has its own name back.
    under.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    reached.focus();
    assert.deepEqual([onShow(), under.classList.contains("qp-name-shown"), reached.classList.contains("qp-name-shown")],
        [[true, "RustRover 2026.3"], false, true]);

    // The pointer leaving its own card does not take the keyboard's name with it.
    under.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(HIDE_DELAY);
    assert.deepEqual(onShow(), [true, "RustRover 2026.3"]);
    // Nor does it pass over the card the keyboard is on and off it.
    reached.emit("pointerover");
    reached.emit("pointerout", {relatedTarget: null});
    t.mock.timers.tick(60_000);
    assert.deepEqual(onShow(), [true, "RustRover 2026.3"]);

    // The keyboard leaving does; a whole name reached next says nothing.
    reached.emit("focusout", {relatedTarget: plain});
    assert.deepEqual([label.shown, reached.classList.contains("qp-name-shown")], [false, false]);

    // The pointer's name on show, the keyboard reaching a whole name: the pointer's goes on.
    under.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    plain.focus();
    assert.deepEqual(onShow(), [true, "Visual Studio Code"]);
});

test("a card gone before its rest, or with its name on show, leaves nothing behind", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    clean(t);
    const view = await import("./view.js");
    const layout = {
        columns: 10, rows: 7, groups: [], bindings: {}, workspaces: [{id: 1, title: "默认", columns: 10, rows: 7}],
        cards: [{id: 7, title: "Visual Studio Code 2024", span: {w: 1, h: 1}, place: {kind: "grid", workspace: 1, group: null, x: 0, y: 0}}],
    };
    const draw = () => view.render(layout, false, new Set(), new Set(), null);
    // The card as the page draws it, with a name too long for it.
    const node = () => {
        const control = view.grid.querySelector('[data-object="7"]');
        Object.assign(control.children[1], {scrollWidth: 190, clientWidth: 56, checkVisibility: () => true});
        return control;
    };
    Object.assign(label.box, {width: 160, height: 23});
    draw();
    const shown = node();
    shown.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY);
    assert.deepEqual([label.shown, shown.classList.contains("qp-name-shown")], [true, true]);

    // Drawn again — a card removed, a group dissolved, the tier changed: the name goes, and the
    // old card (gone with the drawing) is not left without its name.
    draw();
    assert.deepEqual([label.shown, shown.classList.contains("qp-name-shown"), shown.isConnected], [false, false, false]);

    // Rested on, and gone before the rest is up: nothing shows later for what is no longer there.
    const gone = node();
    gone.emit("pointerover");
    t.mock.timers.tick(SHOW_DELAY / 2);
    draw();
    t.mock.timers.tick(SHOW_DELAY);
    assert.equal(label.shown, false);
});
