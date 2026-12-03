// Pure geometry for anchor popovers: which side of the anchor to use and
// where the box ends up. DOM measurement stays in popover.js.

export const SIDES = ["bottom", "top", "right", "left"];
const GAP = 6;
const EDGE = 8;
// Only a box larger than the viewport can still overflow once clamped; that
// case must lose to any amount of overlap.
const OVERFLOW = 1e6;

export function intersect(a, b) {
    const rect = {
        left: Math.max(a.left, b.left),
        top: Math.max(a.top, b.top),
        width: Math.min(a.left + a.width, b.left + b.width) - Math.max(a.left, b.left),
        height: Math.min(a.top + a.height, b.top + b.height) - Math.max(a.top, b.top),
    };
    return rect.width > 0 && rect.height > 0 ? rect : null;
}

const area = ({width, height}) => width * height;
const overlap = (a, b) => area(intersect(a, b) ?? {width: 0, height: 0});

function unclamped(side, anchor, size) {
    // A point anchor opens like a menu: the box starts at the point instead of
    // being centred on it.
    const point = anchor.width === 0 && anchor.height === 0;
    const center = anchor.left + anchor.width / 2 - size.width / 2;
    const lead = point ? GAP : 0;
    switch (side) {
        case "bottom": return {left: point ? anchor.left + GAP : center, top: anchor.top + anchor.height + GAP};
        case "top": return {left: point ? anchor.left + GAP : center, top: anchor.top - GAP - size.height};
        case "right": return {left: anchor.left + anchor.width + GAP, top: anchor.top + lead};
        default: return {left: anchor.left - GAP - size.width, top: anchor.top + lead};
    }
}

function clamp(rect, frame) {
    const range = (start, size, extent) =>
        Math.min(Math.max(start, EDGE), Math.max(EDGE, extent - EDGE - size));
    return {
        ...rect,
        left: range(rect.left, rect.width, frame.width),
        top: range(rect.top, rect.height, frame.height),
    };
}

/**
 * Place a box of `size` next of `anchor`. Each side is judged on where the box
 * would really end up: it must not leave the viewport, cover the anchor or
 * cover a rect in `avoid`. The first side in `order` with the least overlap
 * wins, so a small shift along an edge beats jumping to another side. An
 * anchor scrolled out of view is treated as a point pulled onto the viewport.
 */
export function placePopover({anchor, size, viewport, avoid = [], order = SIDES}) {
    const frame = {left: 0, top: 0, width: viewport.width, height: viewport.height};
    const pull = (value, extent) => Math.min(Math.max(value, EDGE), Math.max(EDGE, extent - EDGE));
    let base = intersect(anchor, frame)
        ?? {left: pull(anchor.left, frame.width), top: pull(anchor.top, frame.height), width: 0, height: 0};
    // A menu or drop point sits inside the card or cell it refers to. Lay the
    // box out from that rect's edges, or every side would clip its corner.
    const within = rect => anchor.left >= rect.left && anchor.left <= rect.left + rect.width
        && anchor.top >= rect.top && anchor.top <= rect.top + rect.height;
    if (anchor.width === 0 && anchor.height === 0) {
        const host = avoid.find(within);
        if (host) base = intersect(host, frame) ?? base;
    }
    let best = null;
    for (const side of order) {
        const box = clamp({...unclamped(side, base, size), width: size.width, height: size.height}, frame);
        // Only a box larger than the viewport can still overflow after clamping.
        const score = OVERFLOW * (area(box) - overlap(box, frame)) + overlap(box, base)
            + avoid.reduce((sum, rect) => sum + overlap(box, rect), 0);
        if (!best || score < best.score) best = {left: box.left, top: box.top, side, score};
    }
    return best;
}
