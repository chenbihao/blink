import assert from "node:assert/strict";
import {beforeEach, test} from "node:test";
import {readFileSync} from "node:fs";
import {installPanel, standInImages} from "./panel-test-support.mjs";

// The preview of a stashed image on a recording host: what it asks for, what
// it shows, and what it lets go. The shared viewer under it is real; when a
// picture loads and what an object URL is are the test's to answer.

const panel = installPanel();
// The preview and the column it leaves room for, as the page has them, with the room a window leaves them.
const pane = panel.byId.get("image-preview");
const header = pane.firstElementChild;
const bar = panel.byId.get("preview-image-actions");
const closeButton = panel.byId.get("preview-image-close");
const frame = panel.byId.get("preview-image-frame");
const failure = panel.byId.get("preview-image-failure");
const column = panel.byId.get("sidebar");
frame.clientWidth = 360;
frame.clientHeight = 300;

const image = {id: 7, version: 3, width: 1536, height: 4608, saved_at: 1764573600000};
const other = {id: 8, version: 1, width: 640, height: 480, saved_at: 1764573601000};

// What the host answers each read of a picture with, in order; an unanswered
// queue gives the bytes of a picture.
const DEFAULT = Symbol("default");
const asked = [];
const answers = [];
let epoch = 1;
globalThis.__TAURI__ = {core: {invoke(command, args) {
    assert.equal(command, "quick_panel_image");
    asked.push(args);
    const answer = answers.shift() ?? DEFAULT;
    return answer === DEFAULT ? Promise.resolve(new Uint8Array([137, 80])) : answer(args);
}}};

// The object URLs the preview makes, and whether it let each go.
let made = 0;
const live = new Set();
URL.createObjectURL = () => {const url = `blob:${++made}`; live.add(url); return url;};
URL.revokeObjectURL = url => live.delete(url);

const {createImagePreview, previewWidth} = await import("./image-preview.js");
const {setLang} = await import("../i18n/index.js");

/** A preview over the host, with what it was asked to do and where it sent the keyboard. */
let last;
function create(visible = () => false) {
    const ran = [], focused = [];
    const preview = last = createImagePreview({
        epoch: () => epoch,
        act: (image, action) => {ran.push([image.id, action]);},
        focus: id => focused.push(id),
        visible,
        isDialogOpen: () => false,
    });
    return {preview, ran, focused};
}

// The preview is one element shared by every test: each starts with it closed
// and nothing of the last one still asked for or held.
beforeEach(() => {
    last?.reset();
    last = null;
    document.activeElement = document.body;
    // The room of a wide window, as the page starts out; nothing of it can be measured until a test lays it out.
    frame.clientWidth = 360;
    frame.clientHeight = 300;
    for (const element of [panel.content, pane, frame, column]) element.box.width = 0;
    column.box.left = 0;
    asked.length = 0;
    answers.length = 0;
    live.clear();
});

const settle = async (rounds = 2) => {for (let i = 0; i < rounds; i++) await new Promise(resolve => setImmediate(resolve));};
const root = () => frame.firstElementChild;
const viewport = () => root()?.firstElementChild;
const picture = () => viewport()?.firstElementChild;
const caption = () => root()?.lastElementChild.textContent;
/** What the title bar offers, in order, each by what it does and by its name. */
const offers = () => bar.children.map(node => node.dataset.act);
const words = () => bar.children.map(node => node.getAttribute("aria-label"));
const shown = () => [pane.dataset.sidebarItem, pane.dataset.sidebarRevision, pane.hidden];
/** What is said of a picture that did not load, under it: the notice, then the way to try again. */
const said = () => failure.hidden ? [] : failure.children.map(node => node.getAttribute("aria-label") ?? node.textContent);
const drawn = () => document.documentElement.style["--qp-preview-width"];
const zoom = (node, factor, x = 180, y = 150) => viewport().emit("wheel",
    {deltaY: -Math.log(factor) / 0.002, deltaMode: 0, clientX: x, clientY: y});
const place = transform => transform.match(/translate\(([-\d.]+)px, ([-\d.]+)px\) scale\(([\d.]+)\)/).slice(1).map(Number);

test("a hover shows the thumbnail in the shared viewer; opening it on purpose reads the original into the same view", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview, focused} = create();
    preview.enter(image);
    t.mock.timers.tick(179);
    assert.equal(pane.hidden, true, "the pointer rests a moment before anything shows");
    t.mock.timers.tick(1);
    await settle();
    assert.deepEqual(shown(), ["image:7", "3", false], "the preview carries the identity of the image it shows");
    assert.deepEqual(asked.map(({id, version, thumbnail}) => [id, version, thumbnail]), [[7, 3, true]], "a hover reads the thumbnail only");
    images.answer(images.asked.at(-1), 384, 1152);
    await settle();
    assert.equal(picture(), images.asked[0], "the thumbnail is on show in the shared viewer");
    assert.equal(viewport().style.height, "300px", "a long image is drawn to the height there is");
    assert.equal(caption(), "滚轮缩放 · 拖拽平移 · 双击复位", "a thumbnail's pixels are not the image's: no percentage until the original is");
    assert.deepEqual([offers(), words()], [["copy", "restore"], ["复制图片", "钉回桌面"]],
        "the title bar offers copying and the way back to the desktop, each by an icon and its name");
    assert.ok(bar.children.every(node => node.children.length === 1 && node.children[0].classList.contains("icon")),
        "each is an icon alone: a narrow preview has no room for words");

    // Zoomed into the thumbnail, then opened on purpose: the original takes its place where it is.
    const viewer = root();
    zoom(picture(), 4, 100, 60);
    const [x, y, scale] = place(picture().style.transform);
    assert.ok(scale > 1, "zoomed in");
    preview.open(image, true);
    await settle();
    assert.deepEqual(asked.at(-1), {epoch: 1, id: 7, version: 3, thumbnail: false}, "opening it on purpose reads the original");
    images.answer(images.asked.at(-1), 1536, 4608);
    await settle();
    assert.equal(root(), viewer, "the viewer stays: what the user was looking at is not started over");
    assert.equal(picture(), images.asked[1], "the original is on show in its place");
    const [x2, y2, scale2] = place(picture().style.transform);
    assert.ok(Math.abs(x2 - x) < 1e-9 && Math.abs(y2 - y) < 1e-9 && Math.abs(scale2 * 4 - scale) < 1e-9,
        "the part of the picture on show stays where it is, at the same size");
    assert.equal(caption(), "26% · 滚轮缩放 · 拖拽平移 · 双击复位", "the original's own scale is worth saying");
    assert.equal(live.size, 1, "the thumbnail's bytes are let go once the original is on show");

    // Opened on purpose: the pointer leaving does not close it.
    pane.emit("pointerleave");
    t.mock.timers.tick(1000);
    assert.equal(pane.hidden, false);
    closeButton.emit("click");
    assert.deepEqual([shown(), live.size, focused], [[undefined, undefined, true], 0, [7]],
        "the close button closes it, lets the original go and sends the keyboard to its card");
});

test("an original that cannot be read leaves the thumbnail on show and offers to try again", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    answers.push(DEFAULT, () => Promise.reject(new Error("sidebar_missing")));
    preview.open(image, true);
    await settle();
    assert.equal(asked.length, 2, "both pictures are asked for at once");
    images.answer(images.asked[0], 384, 1152);
    await settle();
    assert.equal(picture(), images.asked[0], "the thumbnail stays on show");
    assert.deepEqual([offers(), words(), said(), pane.hasAttribute("data-failed")],
        [["copy", "restore"], ["复制图片", "钉回桌面"], ["无法读取原图，当前显示缩略图。", "重试"], true],
        "the tools stay in the title bar; what went wrong is said under the picture");

    // Trying again reads the original once more; it takes the thumbnail's place and the notice goes.
    const retry = failure.querySelector('[data-act="retry"]');
    retry.focus();
    retry.emit("click");
    retry.emit("click");
    await settle();
    assert.equal(asked.length, 3);
    assert.equal(asked[2].thumbnail, false);
    images.answer(images.asked.at(-1), 1536, 4608);
    await settle();
    assert.equal(picture(), images.asked.at(-1));
    assert.deepEqual([offers(), said(), pane.hasAttribute("data-failed")], [["copy", "restore"], [], false]);
    assert.equal(live.size, 1);
    assert.equal(document.activeElement, frame, "focus stays in the preview when the retry button disappears");
});

test("a late thumbnail failure cannot replace an original that already loaded", async () => {
    const images = standInImages();
    const {preview} = create();
    let answerOriginal;
    answers.push(DEFAULT, () => new Promise(resolve => { answerOriginal = resolve; }));
    preview.open(image, true);
    await settle();
    answerOriginal(new Uint8Array([137, 80]));
    await settle();
    images.answer(images.asked[1], 1536, 4608);
    await settle();
    images.fail(images.asked[0]);
    await settle();
    assert.equal(picture(), images.asked[1]);
    assert.deepEqual([offers(), failure.hidden], [["copy", "restore"], true]);
    assert.equal(live.size, 1);
});

test("a picture that does not decode is as one that could not be read: said in the preview, with a way to try again", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    preview.enter(image);
    t.mock.timers.tick(180);
    await settle();
    images.fail(images.asked[0]);
    await settle();
    assert.equal(frame.children.length, 0, "nothing is on show");
    assert.deepEqual([offers(), words(), said()],
        [["copy", "restore"], ["复制图片", "钉回桌面"], ["无法读取此图。", "重试"]]);
    assert.equal(live.size, 0, "a picture that did not decode is let go");
    // Trying again decodes the thumbnail again; its bytes were had, so they are not read twice.
    failure.querySelector('[data-act="retry"]').emit("click");
    await settle();
    assert.deepEqual([asked.length, images.asked.length], [1, 2]);
    images.answer(images.asked[1], 384, 1152);
    await settle();
    assert.equal(picture(), images.asked[1]);
    assert.deepEqual([offers(), failure.hidden], [["copy", "restore"], true]);
});

test("what was asked for a preview that has since closed, changed or left its session is dropped, and nothing of it is kept", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview, focused} = create();
    // Closed: the thumbnail a hover asked for arrives after the pointer went and the buffer ran out.
    preview.enter(image);
    t.mock.timers.tick(180);
    await settle();
    pane.emit("pointerleave");
    t.mock.timers.tick(240);
    assert.equal(pane.hidden, true);
    images.answer(images.asked[0], 384, 1152);
    await settle();
    assert.deepEqual([frame.children.length, live.size], [0, 0], "a late thumbnail shows nothing and is let go");

    // Changed: the hover went to another image before the first one's original arrived.
    preview.open(image, true);
    await settle();
    images.answer(images.asked[1], 384, 1152);
    const late = images.asked[2];
    preview.open(other, true);
    await settle();
    images.answer(images.asked[3], 640, 480);
    await settle();
    images.answer(late, 1536, 4608);
    await settle();
    assert.deepEqual([picture(), shown()], [images.asked[3], ["image:8", "1", false]],
        "the first image's original does not land in the second image's preview");
    assert.equal(live.size, 2, "held: the picture on show, and the original still on its way to it");

    // Left its session: the panel was opened again while an original was on its way.
    const pending = images.asked[4];
    epoch += 1;
    images.answer(pending, 640, 480);
    await settle();
    assert.equal(picture(), images.asked[3], "a read of a session that has gone shows nothing");

    // Gone from the list: the preview goes, and the keyboard follows.
    closeButton.focus();
    preview.reconcile([]);
    assert.deepEqual([shown(), live.size, focused], [[undefined, undefined, true], 0, [8]]);
});

test("the same image at a new version — an edit of it confirmed while it was on show — is followed, not closed", async () => {
    const images = standInImages();
    const {preview, focused} = create();
    // The original of each version is read on the test's word: which picture is
    // the thumbnail's and which the original's is otherwise the order of a moment.
    let answerOriginal, answerEdited;
    answers.push(DEFAULT, () => new Promise(resolve => { answerOriginal = resolve; }));
    preview.open(image, true);
    await settle();
    images.answer(images.asked[0], 384, 1152);
    await settle();
    assert.equal(picture(), images.asked[0], "the thumbnail of the version that was is on show");
    answers.push(DEFAULT, () => new Promise(resolve => { answerEdited = resolve; }));
    bar.querySelector('[data-act="copy"]').focus();
    preview.reconcile([{...image, version: 4}]);
    assert.deepEqual(shown(), ["image:7", "4", false], "the preview stays, as the image it is now");
    assert.equal(document.activeElement.dataset.act, "copy", "the keyboard stays on its button");
    await settle();
    assert.deepEqual(asked.slice(2).map(({id, version, thumbnail}) => [id, version, thumbnail]),
        [[7, 4, true], [7, 4, false]], "the thumbnail and the original are read for the new version");
    images.answer(images.asked[1], 384, 1152);
    await settle();
    assert.equal(picture(), images.asked[1], "the new thumbnail is on show");
    answerEdited(new Uint8Array([137, 80]));
    await settle();
    images.answer(images.asked[2], 1600, 900);
    await settle();
    assert.equal(picture(), images.asked[2], "then the new original takes its place");
    answerOriginal(new Uint8Array([137, 80]));
    await settle();
    assert.deepEqual([picture(), images.asked.length], [images.asked[2], 3],
        "the original of the version that was arrives late and is not so much as decoded");
    assert.equal(live.size, 1, "only the picture on show is held");
    assert.deepEqual(focused, [], "nothing sent the keyboard away");
    // It is still a preview opened on purpose: the pointer leaving does not close it.
    pane.emit("pointerleave");
    await settle();
    assert.equal(pane.hidden, false);
});

test("a hovered preview follows the image it shows to a new version and goes on closing like a hover", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    preview.enter(image);
    t.mock.timers.tick(180);
    await settle();
    images.answer(images.asked[0], 384, 1152);
    await settle();
    assert.deepEqual(asked.map(({version, thumbnail}) => [version, thumbnail]), [[3, true]], "a hover reads the thumbnail only");
    preview.reconcile([{...image, version: 4}]);
    await settle();
    assert.deepEqual(shown(), ["image:7", "4", false]);
    assert.deepEqual(asked.slice(1).map(({version, thumbnail}) => [version, thumbnail]), [[4, true]], "the new thumbnail, and no original");
    images.answer(images.asked[1], 1600, 900);
    await settle();
    assert.equal(picture(), images.asked[1]);
    pane.emit("pointerleave");
    t.mock.timers.tick(240);
    assert.equal(pane.hidden, true);
});

test("a drag keeps a hovered preview on show; once it ends, the hover buffer takes over", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    preview.enter(image);
    t.mock.timers.tick(180);
    await settle();
    images.answer(images.asked[0], 1200, 800);
    await settle();
    // Fitted, there is nothing to drag.
    viewport().emit("pointerdown", {button: 0, pointerId: 1, clientX: 180, clientY: 150});
    assert.equal(viewport().classList.contains("is-dragging"), false);
    zoom(picture(), 4);
    viewport().emit("pointerdown", {button: 0, pointerId: 1, clientX: 180, clientY: 150});
    assert.equal(viewport().classList.contains("is-dragging"), true);
    // The pointer goes elsewhere while the drag is under way, and the buffer time passes.
    pane.emit("pointerleave");
    t.mock.timers.tick(1000);
    assert.equal(pane.hidden, false, "a picture being dragged is not closed out from under the pointer");
    // The drag is cancelled: the buffer starts from there.
    viewport().emit("pointercancel", {pointerId: 1});
    assert.equal(viewport().classList.contains("is-dragging"), false);
    t.mock.timers.tick(239);
    assert.equal(pane.hidden, false);
    t.mock.timers.tick(1);
    assert.equal(pane.hidden, true, "once the drag is over the preview closes like a hover");
});

test("the bar goes by the same state as the card's menu, keeps the keyboard on its button, and acts on the image on show", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    standInImages();
    const desktop = new Set();
    const {preview, ran} = create(id => desktop.has(id));
    preview.open(image, true);
    assert.equal(words()[1], "钉回桌面", "off the desktop, the image goes back where it was");
    desktop.add(7);
    preview.reconcile([image]);
    assert.equal(words()[1], "聚焦桌面钉图", "on it, the user is taken to that window");
    bar.children[1].focus();
    desktop.clear();
    preview.reconcile([image]);
    assert.deepEqual([words()[1], document.activeElement.dataset.act], ["钉回桌面", "restore"],
        "the bar drawn again leaves the keyboard on the same button");
    bar.children[0].emit("click");
    bar.children[1].emit("click");
    assert.deepEqual(ran, [[7, "copy"], [7, "restore"]]);
});

test("the picture follows the room the frame has; a room that did not change leaves the view alone", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    preview.open(image, true);
    await settle();
    images.answer(images.asked[0], 1200, 800);
    await settle();
    assert.equal(viewport().style.height, "240px");
    zoom(picture(), 2);
    const zoomed = picture().style.transform;
    preview.refit();
    assert.equal(picture().style.transform, zoomed, "nothing moved under it: the zoom stays");
    // The window was made narrow: the picture is fitted to what there is now.
    frame.clientWidth = 210;
    frame.clientHeight = 200;
    preview.refit();
    assert.deepEqual([viewport().style.height, picture().style.transform, offers()],
        ["140px", "translate(0px, 0px) scale(0.175)", ["copy", "restore"]]);
});

test("what the viewer takes around a picture — its caption, and the margin above it — comes off the room the picture gets", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    preview.open(image, true);
    await settle();
    images.answer(images.asked[0], 384, 1152);
    await settle();
    // A tall picture takes all the height it is given, with nothing else measured.
    assert.equal(viewport().style.height, "300px");
    // The viewer as a page lays it out: a 300px viewport in a 327px whole, the caption and its margin below.
    Object.defineProperty(root(), "offsetHeight", {value: 327});
    Object.defineProperty(viewport(), "offsetHeight", {value: 300});
    frame.clientHeight = 320;
    preview.refit();
    assert.equal(viewport().style.height, "293px", "the picture gets the frame less everything around it, margin included");
});

test("a preview opened for a dialog is not, and one asked for in a language is drawn in it", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    standInImages();
    let dialog = true;
    const preview = createImagePreview({epoch: () => epoch, act() {}, focus() {}, visible: () => false, isDialogOpen: () => dialog});
    preview.enter(image);
    t.mock.timers.tick(180);
    preview.open(image, true);
    assert.deepEqual([asked.length, pane.hidden], [0, true], "nothing is shown under a dialog");
    dialog = false;
    setLang("en");
    try {
        preview.open(image, true);
        preview.label();
        await settle();
        assert.deepEqual([closeButton.getAttribute("aria-label"), frame.getAttribute("aria-label"), header.firstElementChild.textContent, words()],
            ["Close", "Preview", "Image · 1536 × 4608", ["Copy image", "Pin back to desktop"]]);
    } finally {
        setLang("zh");
    }
});

test("a preview is as wide as its picture is tall in the picture's own proportion: a hovered one keeps to a modest share of the room, one opened on purpose may take all of it", () => {
    const wide = {width: 1600, height: 900}, tall = {width: 900, height: 1600};
    // A wide picture wants more than a hover is given; a tall one less than the narrowest preview.
    assert.equal(previewWidth(wide, false, {tall: 300, room: 1000}), 390);
    assert.equal(previewWidth(wide, true, {tall: 300, room: 1000}), 533, "opened on purpose, as wide as 300px of it is in proportion");
    assert.equal(previewWidth(wide, true, {tall: 300, room: 400}), 400, "and never wider than the room the panel leaves");
    assert.equal(previewWidth(tall, false, {tall: 300, room: 1000}), 210);
    assert.equal(previewWidth(tall, true, {tall: 300, room: 1000}), 210, "a tall picture is not given width it cannot fill");
    assert.equal(previewWidth(wide, false, {tall: 300, room: 240}), 240, "a narrow window gives what it has");
    assert.equal(previewWidth(tall, true, {tall: 300, room: 150}), 210, "but never less than the tools fit in");
    // A picture whose size is not known is drawn as a square one.
    assert.equal(previewWidth({width: 0, height: 0}, true, {tall: 300, room: 1000}), 300);
});

test("the preview is drawn to that width from the room the panel leaves, and the notice at the foot of the panel is told it", async t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const images = standInImages();
    const {preview} = create();
    const wide = {id: 9, version: 1, width: 1600, height: 900, saved_at: 0};
    // A window whose content is 1000px wide, the column taking the last 200px, and a
    // preview that draws 18px around its frame.
    column.box.left = 800;
    pane.box.width = 378;
    frame.box.width = 360;
    assert.ok(!drawn(), "nothing is told while no preview is on show");

    // A hover keeps to its share: 390px at the most, with what the preview draws around the frame.
    preview.enter(wide);
    t.mock.timers.tick(180);
    assert.equal(drawn(), "408px", "the width is settled before the picture arrives, so the preview does not open at one width and change it");
    await settle();
    images.answer(images.asked[0], 1600, 900);
    await settle();
    assert.equal(drawn(), "408px");

    // Opened on purpose it may take the room. There is 1000 - 200 - 18 of it, and 300px
    // of a 16:9 picture is 533 wide.
    preview.open(wide, true);
    assert.equal(drawn(), "551px", "a hovered image made a point of is given the room");
    images.answer(images.asked.at(-1), 1600, 900);
    await settle();
    assert.equal(drawn(), "551px");

    // The window was made narrow: the picture is drawn to the room there is now.
    column.box.left = 300;
    preview.refit();
    assert.equal(drawn(), "300px", "the 282px left of the column, with what the preview draws around the frame");
    // Narrower still than the narrowest preview: it keeps the width its tools fit in.
    column.box.left = 200;
    preview.refit();
    assert.equal(drawn(), "228px");
    // Made wide but short: the picture is as wide as it is tall in proportion.
    column.box.left = 800;
    frame.clientHeight = 276;
    preview.refit();
    assert.equal(drawn(), "509px");

    closeButton.emit("click");
    assert.equal(drawn(), "", "with nothing on show the notice at the foot is no longer held back");
});

test("the stylesheet keeps the tools of a preview on show: they never yield to the title, in a narrow window too", () => {
    const sheet = readFileSync(new URL("../../css/views/quick-panel-sidebar.css", import.meta.url), "utf8");
    const rule = selector => sheet.slice(sheet.indexOf(selector)).split("}")[0];
    assert.match(rule(".qp-image-tools {"), /flex:\s*none/, "the tools keep their width");
    assert.match(rule(".qp-window .qp-image-header button {"), /flex:\s*none/, "each of them, too");
    assert.match(rule(".qp-image-header strong {"), /flex:\s*1;\s*min-width:\s*0;[^}]*text-overflow:\s*ellipsis/, "it is the title that gives up its room");
    assert.match(rule(".qp-preview-pane {"), /overflow:\s*hidden/, "and nothing spills out of the preview");
    assert.match(rule(":root[data-narrow] .qp-note-preview {"), /min\(340px,\s*max\(210px/, "too narrow for the column, a preview keeps a width its tools fit in");
    // What went wrong with a picture is said under it, beside the way to try again — not
    // in the title bar, and not on the picture.
    assert.match(rule(".qp-preview-failure {"), /display:\s*flex/, "a line of its own");
    assert.match(rule(".qp-image-preview[data-failed] {"), /grid-template-rows:\s*auto minmax\(0, 1fr\) auto/, "which takes its height from the picture, not from the title bar");
});
