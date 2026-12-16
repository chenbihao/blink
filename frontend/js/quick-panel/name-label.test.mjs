import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The panel's own name for what the pointer rests on or the keyboard is on (0.31.13): where it
// goes, what it names, and when it shows and goes. The browser's tooltip has no part in it.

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
