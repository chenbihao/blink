import assert from "node:assert/strict";
import {test} from "node:test";
import {intersect, placePopover} from "./placement.js";

const viewport = {width: 800, height: 600};
const anchor = {left: 100, top: 100, width: 64, height: 64};
const size = {width: 240, height: 140};
const place = options => placePopover({anchor, size, viewport, ...options});
const inside = ({left, top}) => left >= 8 && top >= 8 && left + size.width <= 792 && top + size.height <= 592;

test("a popover opens below its anchor and stays inside the viewport", () => {
    const {left, top, side} = place({});
    assert.deepEqual({left, top, side}, {left: 12, top: 170, side: "bottom"});
    assert.ok(inside({left, top}));
});

test("it flips above an anchor near the bottom edge instead of covering it", () => {
    const result = placePopover({anchor: {...anchor, top: 500}, size, viewport});
    assert.equal(result.side, "top");
    assert.ok(inside(result));
    assert.ok(result.top + size.height < 500);
});

test("it moves off the cell being previewed even when another side is needed", () => {
    const low = {...anchor, top: 300};
    const put = options => placePopover({anchor: low, size, viewport, ...options});
    const preview = {left: 100, top: 370, width: 64, height: 64};
    assert.equal(put({avoid: [preview]}).side, "top");
    // With a preview on every side the preferred one wins the tie.
    const above = {left: 100, top: 230, width: 64, height: 64};
    const right = {left: 300, top: 300, width: 100, height: 100};
    assert.equal(put({avoid: [above, preview, right]}).side, "bottom");
    assert.equal(put({avoid: [preview], order: ["top"]}).side, "top");
    // Too high to fit above, it takes a side rather than covering the preview.
    assert.equal(place({avoid: [{left: 100, top: 170, width: 64, height: 64}]}).side, "right");
});

test("side placements line up with the top of the anchor", () => {
    const right = placePopover({anchor, size, viewport, order: ["right"]});
    assert.deepEqual({left: right.left, top: right.top, side: right.side}, {left: 170, top: 100, side: "right"});
    assert.equal(right.score, 0);
    const left = placePopover({anchor: {...anchor, left: 300}, size, viewport, order: ["left"]});
    assert.deepEqual({left: left.left, top: left.top, side: left.side}, {left: 54, top: 100, side: "left"});
});

test("a point opens like a menu and is pulled back when it sits at the edge", () => {
    const point = {left: 400, top: 300, width: 0, height: 0};
    const menu = placePopover({anchor: point, size, viewport});
    assert.deepEqual({left: menu.left, top: menu.top, side: menu.side}, {left: 406, top: 306, side: "bottom"});
    // Near the edge it slides along the same side instead of jumping away.
    const edge = placePopover({anchor: {left: 780, top: 300, width: 0, height: 0}, size, viewport});
    assert.deepEqual({left: edge.left, top: edge.top, side: edge.side}, {left: 552, top: 306, side: "bottom"});
    const corner = placePopover({anchor: {left: 796, top: 596, width: 0, height: 0}, size, viewport});
    assert.ok(inside(corner));
});

test("a side that only needs a small shift beats a side that covers the preview", () => {
    // The anchor sits at the top right, the preview to its lower left.
    const button = {left: 714, top: 28, width: 32, height: 32};
    const preview = {left: 364, top: 80, width: 192, height: 192};
    const form = {width: 218, height: 256};
    const result = placePopover({anchor: button, size: form, viewport, avoid: [preview]});
    const box = {left: result.left, top: result.top, ...form};
    assert.equal(result.side, "bottom");
    assert.ok(box.left >= 8 && box.top >= 8 && box.left + form.width <= 792 && box.top + form.height <= 592
        && !intersect(box, preview));
});

test("an anchor scrolled out of view is placed from the nearest edge", () => {
    const result = placePopover({anchor: {...anchor, top: -400}, size, viewport});
    assert.equal(result.side, "bottom");
    assert.deepEqual({left: result.left, top: result.top}, {left: 106, top: 14});
});

test("a point inside the rect to avoid is laid out from that rect's edges", () => {
    // A menu opened on a card, or a drop released on the cell it previews.
    const cell = {left: 328, top: 320, width: 64, height: 64};
    const centre = {left: 360, top: 352, width: 0, height: 0};
    const result = placePopover({anchor: centre, size, viewport, avoid: [cell]});
    assert.equal(result.side, "bottom");
    assert.equal(intersect({left: result.left, top: result.top, ...size}, cell), null);
    // Without the rect the box simply opens at the point.
    const loose = placePopover({anchor: centre, size, viewport});
    assert.deepEqual({left: loose.left, top: loose.top}, {left: 366, top: 358});
});

test("a box larger than the viewport is pinned to the margin", () => {
    const result = placePopover({anchor, size: {width: 900, height: 700}, viewport});
    assert.deepEqual({left: result.left, top: result.top}, {left: 8, top: 8});
});

test("intersect reports the shared area and nothing for disjoint rects", () => {
    assert.deepEqual(intersect({left: 0, top: 0, width: 10, height: 10}, {left: 5, top: 5, width: 10, height: 10}),
        {left: 5, top: 5, width: 5, height: 5});
    assert.equal(intersect({left: 0, top: 0, width: 10, height: 10}, {left: 10, top: 0, width: 5, height: 5}), null);
});
