import assert from "node:assert/strict";
import {test} from "node:test";
import {TestElement} from "../settings/tabs/weather-settings-test-helpers.mjs";

globalThis.window ??= {};
const {fitImage, zoomImage, panImage, rescaleImage, createImageViewer} = await import("./image-viewer.js");

test("fit, cursor-centered zoom and pan retain visible bounds for wide and long images", () => {
    for (const [width, height] of [[1200,800], [2459,12448], [40,20]]) {
        const fit = fitImage(width,height,300,200);
        assert.ok(width * fit.scale <= 300 && height * fit.scale <= 200);
        assert.ok(fit.scale <= 1);
        const zoom = zoomImage(fit,2,150,100);
        assert.ok(Math.abs((150 - fit.x) / fit.scale - (150 - zoom.x) / zoom.scale) < 1e-8);
        assert.ok(Math.abs((100 - fit.y) / fit.scale - (100 - zoom.y) / zoom.scale) < 1e-8);
        const maximum = zoomImage(fit,1e6,150,100);
        assert.equal(maximum.scale,4);
        const moved = panImage(maximum,1e6,-1e6);
        assert.ok(moved.x <= Math.max(0,(300 - width * moved.scale) / 2));
        assert.ok(moved.y >= Math.min(0,200 - height * moved.scale));
        assert.deepEqual(zoomImage(maximum,1e-6,150,100),fit);
    }
});

test("an image that takes another's place keeps the part of the picture that was on show", () => {
    // A thumbnail of a long screenshot, zoomed into one corner of the viewport.
    const thumb = zoomImage(fitImage(151,768,300,200),4,60,40);
    // Where the point of the picture under (x, y) lands once an image with
    // other natural dimensions is drawn in the same view.
    const lands = (state, next, x, y) => {
        const [u, v] = [(x - state.x) / state.scale, (y - state.y) / state.scale];
        return [next.x + u * (next.width / state.width) * next.scale, next.y + v * (next.height / state.height) * next.scale];
    };
    // The same picture at twice the resolution: nothing moves at all.
    const doubled = rescaleImage(thumb,{width:302,height:1536});
    for (const [x,y] of [[60,40],[150,100],[299,199]]) {
        const [px,py] = lands(thumb,doubled,x,y);
        assert.ok(Math.abs(px - x) < 1e-9 && Math.abs(py - y) < 1e-9);
    }
    // A thumbnail's edges are whole pixels, so it is not quite the same shape
    // as the original: columns hold, and a row moves by less than a pixel.
    const original = rescaleImage(thumb,{width:2459,height:12448});
    for (const [x,y] of [[60,40],[299,199]]) {
        const [px,py] = lands(thumb,original,x,y);
        assert.ok(Math.abs(px - x) < 1e-9,"a column stays where it is");
        assert.ok(Math.abs(py - y) < 0.5,"a row moves by less than half a pixel");
    }
    assert.equal(original.scale,thumb.scale / (2459 / 151));
    assert.equal(original.minScale,thumb.minScale / (2459 / 151));
});

// The DOM the viewer needs: a node with a style, a box and pointer capture.
function viewerDom(t) {
    const previousDocument = globalThis.document;
    const capture = new Set();
    const element = () => {
        const node = new TestElement();
        node.style = {};
        node.getBoundingClientRect = () => ({left:0,top:0,width:300,height:200});
        node.setPointerCapture = id => capture.add(id);
        node.hasPointerCapture = id => capture.has(id);
        node.releasePointerCapture = id => capture.delete(id);
        node.replaceChildren = (...children) => {node.children = children;};
        return node;
    };
    globalThis.document = {createElement: element};
    t.after(() => {globalThis.document = previousDocument;});
    return {element, capture};
}

const wheel = (viewport, deltaY, x = 150, y = 100) => viewport.fire("wheel",{deltaY,deltaMode:0,clientX:x,clientY:y,
    preventDefault() {}, stopPropagation() {}});

test("viewer keeps the original image, captures drags and releases on cancellation or disposal", async t => {
    const {element, capture} = viewerDom(t);
    const image = element();
    image.naturalWidth = 1200;
    image.naturalHeight = 800;
    image.src = "original.gif";
    let started = 0, finished = 0, size = "";
    const viewer = createImageViewer(image,{width:300,maxHeight:200,
        describe: scale => [size,`${Math.round(scale * 100)}%`,"Scroll · Drag · Double-click"],
        onDragStart: () => started++, onDragEnd: () => finished++});
    const [viewport, caption] = viewer.root.children;
    const fitTransform = image.style.transform;
    assert.equal(viewport.style.height,"200px","the viewport is as tall as the fitted picture allows");
    assert.equal(caption.textContent,"25% · Scroll · Drag · Double-click","an empty piece leaves no separator behind");
    await viewport.fire("pointerdown",{button:0,pointerId:1,clientX:150,clientY:100});
    assert.equal(started,0,"fitted images do not start a meaningless drag");
    let prevented = false, stopped = false;
    await viewport.fire("wheel",{deltaY:-350,deltaMode:0,clientX:150,clientY:100,
        preventDefault() {prevented = true;}, stopPropagation() {stopped = true;}});
    assert.ok(prevented && stopped,"zoom does not scroll/navigate the surface around it");
    assert.notEqual(image.style.transform,fitTransform);
    assert.ok(viewport.classList.contains("is-zoomed"));
    await viewport.fire("pointerdown",{button:0,pointerId:1,clientX:150,clientY:100});
    assert.equal(started,1);
    assert.ok(capture.has(1));
    await viewport.fire("pointermove",{pointerId:1,clientX:400,clientY:400});
    await viewport.fire("pointercancel",{pointerId:1});
    assert.equal(finished,1);
    assert.equal(capture.size,0);
    await viewport.fire("pointerdown",{button:0,pointerId:2,clientX:100,clientY:100});
    viewer.dispose();
    viewer.dispose();
    assert.equal(finished,2,"disposal releases an active gesture exactly once");
    await viewport.fire("dblclick");
    assert.equal(image.style.transform,fitTransform);
    size = "924 KB";
    viewer.render();
    assert.equal(caption.textContent,"924 KB · 25% · Scroll · Drag · Double-click");
    assert.equal(image.src,"original.gif","zoom and reset never reload or flatten animation");
    assert.equal(viewport.children[0],image);
});

test("a viewport of another size fits again, and a latecomer takes the old image's place without moving the view", async t => {
    const {element} = viewerDom(t);
    const image = element();
    image.naturalWidth = 768;
    image.naturalHeight = 384;
    const viewer = createImageViewer(image,{width:300,maxHeight:200,describe: scale => [`${Math.round(scale * 100)}%`]});
    const [viewport, caption] = viewer.root.children;
    assert.equal(viewport.style.height,"150px");
    // Zoomed twofold about the centre of the viewport.
    await wheel(viewport,-Math.log(2) / 0.002);
    const [x, y, scale] = image.style.transform.match(/translate\(([-\d.]+)px, ([-\d.]+)px\) scale\(([\d.]+)\)/).slice(1).map(Number);
    assert.ok(Math.abs(scale - 2 * 300 / 768) < 1e-9,"zoomed twofold from the fit");

    const original = element();
    original.naturalWidth = 1536;
    original.naturalHeight = 768;
    viewer.setImage(original);
    assert.equal(viewport.children[0],original,"the original replaces the thumbnail in place");
    assert.deepEqual([original.style.width, original.style.height],["1536px","768px"]);
    const kept = original.style.transform.match(/translate\(([-\d.]+)px, ([-\d.]+)px\) scale\(([\d.]+)\)/).slice(1).map(Number);
    assert.ok(Math.abs(kept[0] - x) < 1e-9 && Math.abs(kept[1] - y) < 1e-9 && Math.abs(kept[2] * 2 - scale) < 1e-9,
        "the same part of the picture stays on show at the same size");
    // What did change is what a pixel of the picture is worth now: the scale
    // is relative to the image's own pixels, and the original has more of them.
    assert.equal(caption.textContent,"39%");

    // The window changed size under it: the picture is fitted to what there is now.
    viewer.refit(600,400);
    assert.equal(viewport.style.height,"300px");
    assert.equal(original.style.transform,"translate(0px, 0px) scale(0.390625)");
    assert.equal(caption.textContent,"39%");
});
